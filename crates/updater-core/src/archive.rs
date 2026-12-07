//! Safe extraction of downloaded archives (`.tar.*`, `.zip`).
//!
//! Entries with absolute paths or `..` components are refused, links may not
//! point outside the destination, and a single top-level directory (the usual
//! `tool-1.2.3-linux-x64/` wrapper) is stripped.

use crate::{Error, Result};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

/// Compression of a tar archive, from its file name.
fn tar_decoder(path: &Path) -> Result<Box<dyn Read>> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let f = BufReader::new(File::open(path)?);
    Ok(if name.ends_with(".gz") || name.ends_with(".tgz") {
        Box::new(flate2::read::MultiGzDecoder::new(f))
    } else if name.ends_with(".xz") || name.ends_with(".txz") {
        // lzma-rs decodes into a writer: go through an anonymous temp file.
        let mut out = tempfile::tempfile()?;
        let mut input = f;
        {
            let mut w = std::io::BufWriter::new(&mut out);
            lzma_rs::xz_decompress(&mut input, &mut w)
                .map_err(|e| Error::Installer(format!("bad xz archive: {e}")))?;
            std::io::Write::flush(&mut w)?;
        }
        std::io::Seek::seek(&mut out, std::io::SeekFrom::Start(0))?;
        Box::new(BufReader::new(out))
    } else if name.ends_with(".zst") || name.ends_with(".tzst") {
        Box::new(
            ruzstd::decoding::StreamingDecoder::new(f)
                .map_err(|e| Error::Installer(format!("bad zstd archive: {e}")))?,
        )
    } else if name.ends_with(".bz2") || name.ends_with(".tbz2") || name.ends_with(".tbz") {
        Box::new(bzip2::read::MultiBzDecoder::new(f))
    } else {
        Box::new(f)
    })
}

/// Joins a relative archive path to `dest`, refusing anything that escapes it.
fn safe_join(dest: &Path, rel: &Path) -> Result<Option<PathBuf>> {
    let mut out = dest.to_path_buf();
    let mut any = false;
    for c in rel.components() {
        match c {
            Component::Normal(p) => {
                out.push(p);
                any = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::Installer(format!(
                    "archive entry escapes the destination: {}",
                    rel.display()
                )))
            }
        }
    }
    Ok(any.then_some(out))
}

/// Extracts `archive` into `dest` (created if missing).
pub fn extract(archive: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    let name = archive
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".zip")
        || name.ends_with(".msix")
        || name.ends_with(".appx")
        || name.ends_with(".msixbundle")
        || name.ends_with(".appxbundle")
    {
        extract_zip(archive, dest)?;
    } else {
        extract_tar(archive, dest)?;
    }
    strip_single_top_dir(dest)
}

fn extract_tar(archive: &Path, dest: &Path) -> Result<()> {
    let mut ar = tar::Archive::new(tar_decoder(archive)?);
    ar.set_preserve_permissions(true);
    ar.set_overwrite(true);
    #[cfg(unix)]
    ar.set_unpack_xattrs(false);
    for entry in ar.entries()? {
        let mut entry = entry?;
        let rel = entry.path()?.into_owned();
        let Some(target) = safe_join(dest, &rel)? else {
            continue;
        };
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            let link = entry
                .link_name()?
                .ok_or_else(|| Error::Installer("link without target".into()))?
                .into_owned();
            // Resolve relative to the link's directory and keep it inside dest.
            let base = if kind.is_hard_link() {
                dest.to_path_buf()
            } else {
                target.parent().unwrap_or(dest).to_path_buf()
            };
            let resolved = normalize(&base.join(&link));
            if link.is_absolute() || !resolved.starts_with(dest) {
                return Err(Error::Installer(format!(
                    "archive link escapes the destination: {} -> {}",
                    rel.display(),
                    link.display()
                )));
            }
        }
        if !matches!(
            kind,
            tar::EntryType::Regular
                | tar::EntryType::Directory
                | tar::EntryType::Symlink
                | tar::EntryType::Link
                | tar::EntryType::Continuous
                | tar::EntryType::GNUSparse
        ) {
            continue; // devices, fifos, pax headers…
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // `unpack_in` re-checks the path and refuses to write through links.
        entry.unpack_in(dest)?;
    }
    Ok(())
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(archive)?))
        .map_err(|e| Error::Installer(format!("bad zip archive: {e}")))?;
    for i in 0..zip.len() {
        let mut file = zip
            .by_index(i)
            .map_err(|e| Error::Installer(format!("bad zip entry: {e}")))?;
        let rel = file.enclosed_name().ok_or_else(|| {
            Error::Installer(format!(
                "archive entry escapes the destination: {}",
                String::from_utf8_lossy(file.name_raw())
            ))
        })?;
        let Some(target) = safe_join(dest, &rel)? else {
            continue;
        };
        if file.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if file.is_symlink() {
            // Rare in release zips; skipping is safer than following.
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&target)?;
        std::io::copy(&mut file, &mut out)?;
        #[cfg(unix)]
        if let Some(mode) = file.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    Ok(())
}

/// Lexically resolves `.` and `..` without touching the file system.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// `dest/tool-1.2.3/{bin,README}` becomes `dest/{bin,README}`.
fn strip_single_top_dir(dest: &Path) -> Result<()> {
    let entries: Vec<_> = std::fs::read_dir(dest)?.collect::<std::io::Result<_>>()?;
    if entries.len() != 1 {
        return Ok(());
    }
    let only = entries[0].path();
    if !only.is_dir() || only.is_symlink() {
        return Ok(());
    }
    let tmp = dest.join(".gh-release-updater-strip");
    std::fs::rename(&only, &tmp)?;
    for e in std::fs::read_dir(&tmp)? {
        let e = e?;
        std::fs::rename(e.path(), dest.join(e.file_name()))?;
    }
    std::fs::remove_dir(&tmp)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_gz(path: &Path, entries: &[(&str, &[u8], u32)]) {
        let f = File::create(path).unwrap();
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for (name, data, mode) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(*mode);
            h.set_cksum();
            b.append_data(&mut h, name, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn extracts_and_strips_top_dir() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("t.tar.gz");
        tar_gz(
            &a,
            &[
                ("tool-1.0/tool", b"\x7fELF", 0o755),
                ("tool-1.0/README.md", b"hi", 0o644),
            ],
        );
        let out = dir.path().join("out");
        extract(&a, &out).unwrap();
        assert!(out.join("tool").is_file());
        assert!(out.join("README.md").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(out.join("tool")).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
    }

    #[test]
    fn refuses_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("evil.tar");
        // tar::Builder refuses `..` itself, so write the header by hand.
        let mut data = Vec::new();
        {
            let mut b = tar::Builder::new(&mut data);
            let mut h = tar::Header::new_gnu();
            h.as_gnu_mut().unwrap().name[..9].copy_from_slice(b"../evil.x");
            h.set_size(1);
            h.set_mode(0o644);
            h.set_cksum();
            b.append(&h, &b"x"[..]).unwrap();
            b.finish().unwrap();
        }
        std::fs::write(&a, &data).unwrap();
        let out = dir.path().join("out");
        assert!(extract(&a, &out).is_err());
        assert!(!dir.path().join("evil.x").exists());
    }

    fn plain_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut data = Vec::new();
        {
            let mut b = tar::Builder::new(&mut data);
            for (name, body) in entries {
                let mut h = tar::Header::new_gnu();
                h.set_size(body.len() as u64);
                h.set_mode(0o755);
                h.set_cksum();
                b.append_data(&mut h, name, *body).unwrap();
            }
            b.finish().unwrap();
        }
        data
    }

    #[test]
    fn xz_and_zstd() {
        let dir = tempfile::tempdir().unwrap();
        let tar = plain_tar(&[("t-1/bin/t", b"\x7fELF"), ("t-1/README", b"r")]);

        let xz = dir.path().join("t.tar.xz");
        let mut out = Vec::new();
        lzma_rs::xz_compress(&mut &tar[..], &mut out).unwrap();
        std::fs::write(&xz, out).unwrap();
        let o1 = dir.path().join("o1");
        extract(&xz, &o1).unwrap();
        assert!(o1.join("bin/t").is_file());

        let zst = dir.path().join("t.tar.zst");
        let out = ruzstd::encoding::compress_to_vec(&tar[..], ruzstd::encoding::CompressionLevel::Fastest);
        std::fs::write(&zst, out).unwrap();
        let o2 = dir.path().join("o2");
        extract(&zst, &o2).unwrap();
        assert!(o2.join("README").is_file());
    }

    #[test]
    fn zip_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("t.zip");
        {
            let mut z = zip::ZipWriter::new(File::create(&a).unwrap());
            let opts = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            z.start_file("app/app.exe", opts).unwrap();
            std::io::Write::write_all(&mut z, b"MZ").unwrap();
            z.start_file("app/data/x.dat", opts).unwrap();
            z.finish().unwrap();
        }
        let out = dir.path().join("out");
        extract(&a, &out).unwrap();
        assert!(out.join("app.exe").is_file());
        assert!(out.join("data/x.dat").is_file());
    }
}
