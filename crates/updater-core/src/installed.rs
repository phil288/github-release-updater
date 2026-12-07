//! Record of what an installation put on this machine, one JSON file per app.
//!
//! Package managers (apt, msiexec) keep their own records; for everything
//! else (AppImages, archives, portable apps, source builds, snaps, flatpaks,
//! MSIX packages, setup programs) this manifest is what makes version
//! detection, in-place updates and a clean uninstall possible.

use crate::assets::AssetKind;
use crate::config::write_atomic;
use crate::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Installer framework of a Windows setup program.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SetupFramework {
    Nsis,
    Inno,
    Squirrel,
    Burn,
    /// Not recognised: run with its own user interface.
    Unknown,
}

impl SetupFramework {
    /// Arguments for an unattended install.
    pub fn silent_install_args(self) -> &'static [&'static str] {
        match self {
            SetupFramework::Nsis => &["/S"],
            SetupFramework::Inno => &["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"],
            SetupFramework::Squirrel => &["--silent"],
            SetupFramework::Burn => &["/quiet", "/norestart"],
            SetupFramework::Unknown => &[],
        }
    }

    /// Arguments added to an `UninstallString` for an unattended uninstall.
    pub fn silent_uninstall_args(self) -> &'static [&'static str] {
        match self {
            SetupFramework::Nsis => &["/S"],
            SetupFramework::Inno => &["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"],
            SetupFramework::Squirrel => &[],
            SetupFramework::Burn => &["/quiet", "/norestart"],
            SetupFramework::Unknown => &[],
        }
    }

    /// Identifies the framework from the bytes of a setup program.
    pub fn sniff(bytes: &[u8]) -> Self {
        let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        if has(b"Nullsoft") || has(b"NullsoftInst") {
            SetupFramework::Nsis
        } else if has(b"Inno Setup") || has(b"JR.Inno.Setup") {
            SetupFramework::Inno
        } else if has(b".wixburn") {
            SetupFramework::Burn
        } else if has(b"SquirrelSetup") || has(b"Squirrel.") || has(b"Update.exe") {
            SetupFramework::Squirrel
        } else {
            SetupFramework::Unknown
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    /// Format that was installed. Source builds are recorded as [`AssetKind::Tarball`]
    /// with [`Self::source_build`] set.
    pub kind: AssetKind,
    /// Build system used, for an app built from source.
    #[serde(default)]
    pub source_build: Option<String>,
    /// Installed release tag (or `branch@commit` for an untagged source build).
    pub version: String,
    /// Directory owned entirely by this installation, removed on uninstall.
    #[serde(default)]
    pub root: Option<PathBuf>,
    /// Files outside `root` created by the installation (command links,
    /// desktop entries, Start Menu shortcuts).
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// Package id in another package manager: snap name, Flatpak application
    /// id, MSIX package name, Debian package name.
    #[serde(default)]
    pub package: Option<String>,
    /// Directory added to the user's PATH (Windows).
    #[serde(default)]
    pub path_entry: Option<PathBuf>,
    /// "Programs and Features" name created by a setup program.
    #[serde(default)]
    pub windows_display_name: Option<String>,
    #[serde(default)]
    pub setup: Option<SetupFramework>,
    /// Commands made available (`~/.local/bin/<name>` or on PATH).
    #[serde(default)]
    pub commands: Vec<String>,
}

impl Manifest {
    pub fn new(kind: AssetKind, version: &str) -> Self {
        Self {
            kind,
            source_build: None,
            version: version.to_string(),
            root: None,
            files: Vec::new(),
            package: None,
            path_entry: None,
            windows_display_name: None,
            setup: None,
            commands: Vec::new(),
        }
    }

    fn path(dir: &Path, id: Uuid) -> PathBuf {
        dir.join(format!("{id}.json"))
    }

    pub fn load(dir: &Path, id: Uuid) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(dir, id)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, dir: &Path, id: Uuid) -> Result<()> {
        write_atomic(&Self::path(dir, id), serde_json::to_string_pretty(self)?.as_bytes())
    }

    pub fn remove(dir: &Path, id: Uuid) -> Result<()> {
        match std::fs::remove_file(Self::path(dir, id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        assert!(Manifest::load(dir.path(), id).is_none());
        let mut m = Manifest::new(AssetKind::AppImage, "v1.2.3");
        m.root = Some("/home/u/.local/share/x".into());
        m.files.push("/home/u/.local/bin/x".into());
        m.save(dir.path(), id).unwrap();
        assert_eq!(Manifest::load(dir.path(), id).unwrap(), m);
        Manifest::remove(dir.path(), id).unwrap();
        assert!(Manifest::load(dir.path(), id).is_none());
        Manifest::remove(dir.path(), id).unwrap();
    }

    #[test]
    fn sniffs_setup_programs() {
        assert_eq!(
            SetupFramework::sniff(b"MZ....NullsoftInst...."),
            SetupFramework::Nsis
        );
        assert_eq!(
            SetupFramework::sniff(b"MZ..Inno Setup Setup Data (6.2.0)"),
            SetupFramework::Inno
        );
        assert_eq!(SetupFramework::sniff(b"MZ...\x00.wixburn\x00"), SetupFramework::Burn);
        assert_eq!(SetupFramework::sniff(b"MZ plain"), SetupFramework::Unknown);
    }
}
