//! SHA-256 / SHA-512 helpers: hashing files and reading published checksum
//! lists (GNU / BSD `*SUMS` files, per-file `.sha256` / `.sha512`, and
//! electron-builder `latest*.yml`).

use crate::assets::Asset;
use base64::Engine;
use sha2::{Digest, Sha256, Sha512};
use std::collections::HashMap;
use std::path::Path;
use tokio::io::AsyncReadExt;

pub async fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub async fn sha512_file(path: &Path) -> std::io::Result<String> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut hasher = Sha512::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Hashes `path` with the algorithm of `expected` (SHA-512 for 128 hex digits,
/// SHA-256 otherwise).
pub async fn hash_file_like(path: &Path, expected: &str) -> std::io::Result<String> {
    if expected.len() == 128 {
        sha512_file(path).await
    } else {
        sha256_file(path).await
    }
}

pub fn algorithm_name(expected: &str) -> &'static str {
    if expected.len() == 128 {
        "SHA-512"
    } else {
        "SHA-256"
    }
}

/// A SHA-256 or SHA-512 digest in hex.
fn is_hash(s: &str) -> bool {
    (s.len() == 64 || s.len() == 128) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// electron-builder `latest*.yml`: `- url: <name>` followed by `sha512: <base64>`.
fn parse_electron_yml(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut url: Option<String> = None;
    for line in text.lines() {
        let t = line.trim().trim_start_matches("- ");
        if let Some(u) = t.strip_prefix("url:").or_else(|| t.strip_prefix("path:")) {
            url = Some(u.trim().trim_matches(['"', '\'']).to_string());
        } else if let Some(h) = t.strip_prefix("sha512:") {
            if let (Some(u), Ok(bytes)) = (
                url.take(),
                base64::engine::general_purpose::STANDARD.decode(h.trim().trim_matches(['"', '\''])),
            ) {
                if bytes.len() == 64 {
                    out.insert(u, hex::encode(bytes));
                }
            }
        }
    }
    out
}

/// Parses GNU (`<hex>  name`, `<hex> *name`) and BSD (`SHA256 (name) = <hex>`)
/// checksum lists into `file name -> lowercase hex`.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        if let Some(rest) = line
            .strip_prefix("SHA256 (")
            .or_else(|| line.strip_prefix("SHA512 ("))
        {
            if let Some((name, hash)) = rest.split_once(") = ") {
                if is_hash(hash.trim()) {
                    out.insert(name.to_string(), hash.trim().to_ascii_lowercase());
                }
            }
            continue;
        }
        if let Some((hash, name)) = line.split_once(char::is_whitespace) {
            let name = name.trim_start().trim_start_matches('*');
            // Some lists prefix names with "./" or a directory.
            let name = name.rsplit('/').next().unwrap_or(name);
            if is_hash(hash) && !name.is_empty() {
                out.insert(name.to_string(), hash.to_ascii_lowercase());
            }
        }
    }
    out
}

/// Where the expected checksum for an asset comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source<'a> {
    /// GitHub API `digest` field.
    Digest(String),
    /// A sibling asset (`<name>.sha256`) or a checksum list (`SHA256SUMS*`).
    File(&'a Asset),
}

/// Every checksum source for `target` among the release assets, best first.
pub fn sources<'a>(target: &Asset, assets: &'a [Asset]) -> Vec<Source<'a>> {
    let mut out = Vec::new();
    if let Some(hex) = target
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && is_hash(h))
    {
        out.push(Source::Digest(hex.to_ascii_lowercase()));
    }
    let lower = target.name.to_ascii_lowercase();
    let unsigned = |n: &str| !n.ends_with(".sig") && !n.ends_with(".asc") && !n.ends_with(".minisig");
    for ext in [".sha256", ".sha256sum", ".sha512", ".sha512sum"] {
        if let Some(a) = assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase() == format!("{lower}{ext}"))
        {
            out.push(Source::File(a));
        }
    }
    for a in assets {
        let n = a.name.to_ascii_lowercase();
        let list = n.starts_with("sha256sum")
            || n.starts_with("sha512sum")
            || n.starts_with("shasums")
            || n.contains("checksum")
            || n.ends_with("sums.txt")
            || n.ends_with("sums");
        if list && unsigned(&n) && !out.contains(&Source::File(a)) {
            out.push(Source::File(a));
        }
    }
    // electron-builder metadata: the platform's file first.
    let mut ymls: Vec<&Asset> = assets
        .iter()
        .filter(|a| {
            let n = a.name.to_ascii_lowercase();
            n.starts_with("latest") && (n.ends_with(".yml") || n.ends_with(".yaml"))
        })
        .collect();
    let linux = lower.ends_with(".appimage") || lower.ends_with(".deb") || lower.ends_with(".snap") || lower.contains("linux");
    ymls.sort_by_key(|a| a.name.to_ascii_lowercase().contains("linux") != linux);
    out.extend(ymls.into_iter().map(Source::File));
    out
}

/// Finds the best checksum source for `target` among the release assets.
pub fn find_source<'a>(target: &Asset, assets: &'a [Asset]) -> Option<Source<'a>> {
    sources(target, assets).into_iter().next()
}

/// Extracts the hash for `target_name` from the content of a checksum file.
/// A file holding only a bare hash (`<hex>`, no name) is accepted too.
pub fn expected_from_file(content: &str, target_name: &str) -> Option<String> {
    let sums = parse_sums(content);
    if let Some(h) = sums.get(target_name) {
        return Some(h.clone());
    }
    let yml = parse_electron_yml(content);
    if let Some(h) = yml.get(target_name) {
        return Some(h.clone());
    }
    // electron-builder lists names with spaces replaced by dashes.
    if let Some(h) = yml.get(&target_name.replace(' ', "-")) {
        return Some(h.clone());
    }
    let first = content.split_whitespace().next()?;
    (sums.is_empty() && yml.is_empty() && is_hash(first)).then(|| first.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "a3f1c4b2e5d6978812345678901234567890abcdefabcdefabcdefabcdef0123";

    #[test]
    fn parses_formats() {
        let text = format!("{H}  wordcraft-0.8.0-linux-x86_64.deb\n{H} *./dist/x.msi\nSHA256 (y.deb) = {H}\n# comment\n");
        let s = parse_sums(&text);
        assert_eq!(s.get("wordcraft-0.8.0-linux-x86_64.deb").unwrap(), H);
        assert_eq!(s.get("x.msi").unwrap(), H);
        assert_eq!(s.get("y.deb").unwrap(), H);
    }

    #[test]
    fn single_hash_file() {
        assert_eq!(expected_from_file(&format!("{H}\n"), "a.deb").unwrap(), H);
        assert_eq!(
            expected_from_file(&format!("{H}  other.deb\n{H}  more.deb"), "a.deb"),
            None
        );
        // A single entry naming another file is not this file's hash.
        assert_eq!(expected_from_file(&format!("{H}  other.deb\n"), "a.deb"), None);
    }

    #[test]
    fn finds_sources() {
        let assets = crate::assets::tests::wordcraft_assets();
        let deb = assets
            .iter()
            .find(|a| a.name.ends_with("linux-x86_64.deb"))
            .unwrap();
        match find_source(deb, &assets) {
            Some(Source::File(a)) => assert_eq!(a.name, "SHA256SUMS.txt"),
            other => panic!("{other:?}"),
        }
        let mut with_digest = deb.clone();
        with_digest.digest = Some(format!("sha256:{H}"));
        assert_eq!(
            find_source(&with_digest, &assets),
            Some(Source::Digest(H.to_string()))
        );
    }

    #[test]
    fn electron_yml() {
        // sha512 of "abc", base64.
        let yml = "version: 1.6.7\nfiles:\n  - url: Obsidian-1.6.7.AppImage\n    sha512: 3a81oZNherrMQXNJriBBMRLm+k6JqX6iCp7u5ktV05ohkpkqJ0/BqDa6PCOj/uu9RU1EI2Q86A4qmslPpUyknw==\n    size: 3\npath: Obsidian-1.6.7.AppImage\n";
        let h = expected_from_file(yml, "Obsidian-1.6.7.AppImage").unwrap();
        assert_eq!(h.len(), 128);
        assert!(h.starts_with("ddaf35a193617aba"));
        let assets = crate::assets::tests::mk(&["Obsidian-1.6.7.AppImage", "latest.yml", "latest-linux.yml"]);
        let srcs = sources(&assets[0], &assets);
        assert_eq!(srcs[0], Source::File(&assets[2]));
    }

    #[tokio::test]
    async fn hashes_sha512() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"abc").unwrap();
        let h = hash_file_like(&p, &"0".repeat(128)).await.unwrap();
        assert!(h.starts_with("ddaf35a193617aba"));
    }

    #[tokio::test]
    async fn hashes_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).await.unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
