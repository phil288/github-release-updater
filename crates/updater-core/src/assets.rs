//! Picks the release asset that fits the current OS and CPU architecture,
//! across every package format this application can install.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    /// `sha256:<hex>` as published by the GitHub API (newer releases only).
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Linux,
    Windows,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    X64,
    Arm64,
    X86,
    Other,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl Platform {
    pub fn current() -> Self {
        let os = if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => Arch::X64,
            "aarch64" => Arch::Arm64,
            "x86" => Arch::X86,
            _ => Arch::Other,
        };
        Platform { os, arch }
    }
}

/// How a release asset is installed.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// Debian package, installed with apt (Ubuntu).
    Deb,
    /// RPM package: recognised but not installable on Ubuntu.
    Rpm,
    /// Self-contained Linux application image.
    AppImage,
    /// Snap package file (`snap install --dangerous`).
    Snap,
    /// Flatpak single-file bundle (`.flatpak`) or reference (`.flatpakref`).
    Flatpak,
    /// `.tar.gz`, `.tar.xz`, `.tar.zst`, `.tar.bz2` archive.
    Tarball,
    /// `.zip` archive.
    Zip,
    /// A bare executable (`tool-linux-amd64`).
    Binary,
    /// Windows Installer package.
    Msi,
    /// MSIX / AppX package or bundle.
    Msix,
    /// A Windows setup program (NSIS, Inno Setup, Squirrel, WiX Burn…).
    SetupExe,
    /// A Windows executable that runs without installation.
    PortableExe,
}

impl AssetKind {
    pub fn label(self) -> &'static str {
        match self {
            AssetKind::Deb => ".deb package",
            AssetKind::Rpm => ".rpm package",
            AssetKind::AppImage => "AppImage",
            AssetKind::Snap => "snap package",
            AssetKind::Flatpak => "Flatpak bundle",
            AssetKind::Tarball => "tar archive",
            AssetKind::Zip => "zip archive",
            AssetKind::Binary => "executable",
            AssetKind::Msi => "MSI installer",
            AssetKind::Msix => "MSIX package",
            AssetKind::SetupExe => "setup program",
            AssetKind::PortableExe => "portable executable",
        }
    }

    /// Preference on `os` (higher is better), or `None` when this kind cannot
    /// be installed there. Spaced so that the kind always outweighs the
    /// architecture and naming bonuses of [`select`].
    pub fn rank(self, os: Os) -> Option<i32> {
        use AssetKind::*;
        match (os, self) {
            (Os::Linux, Deb) => Some(140),
            (Os::Linux, AppImage) => Some(120),
            (Os::Linux, Flatpak) => Some(100),
            (Os::Linux, Snap) => Some(80),
            (Os::Linux, Tarball) => Some(60),
            (Os::Linux, Zip) => Some(50),
            (Os::Linux, Binary) => Some(40),
            (Os::Windows, Msi) => Some(140),
            (Os::Windows, SetupExe) => Some(120),
            (Os::Windows, Msix) => Some(100),
            (Os::Windows, Zip) => Some(60),
            (Os::Windows, Tarball) => Some(50),
            (Os::Windows, PortableExe) => Some(40),
            _ => None,
        }
    }

    /// The OS this format belongs to, when the format itself says so.
    fn native_os(self) -> Option<OsTag> {
        use AssetKind::*;
        match self {
            Deb | Rpm | AppImage | Snap | Flatpak => Some(OsTag::Linux),
            Msi | Msix | SetupExe | PortableExe => Some(OsTag::Windows),
            Tarball | Zip | Binary => None,
        }
    }

    /// Formats installed into the user's home without a password / UAC prompt.
    pub fn user_space(self) -> bool {
        matches!(
            self,
            AssetKind::AppImage
                | AssetKind::Flatpak
                | AssetKind::Tarball
                | AssetKind::Zip
                | AssetKind::Binary
                | AssetKind::Msix
                | AssetKind::PortableExe
        )
    }
}

/// Operating system named in an asset file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsTag {
    Linux,
    Windows,
    Mac,
    /// FreeBSD, Android, Solaris…: never installable here.
    Foreign,
}

impl OsTag {
    fn is(self, os: Os) -> bool {
        matches!(
            (self, os),
            (OsTag::Linux, Os::Linux) | (OsTag::Windows, Os::Windows)
        )
    }
}

fn word(alts: &str) -> Regex {
    Regex::new(&format!("(?i)(?:^|[^a-z0-9])(?:{alts})(?:[^a-z0-9]|$)")).unwrap()
}

static X64: LazyLock<Regex> =
    LazyLock::new(|| word("x86_64|x86-64|amd64|x64|win64|linux64|64bit|64-bit"));
static ARM64: LazyLock<Regex> = LazyLock::new(|| word("aarch64|arm64|armv8"));
static X86: LazyLock<Regex> =
    LazyLock::new(|| word("x86|i386|i486|i586|i686|386|win32|ia32|linux32|32bit|32-bit"));
static OTHER: LazyLock<Regex> = LazyLock::new(|| {
    word("riscv64|armhf|armel|arm|armv5|armv6|armv7|armv6l|armv7l|armv7hf|ppc64|ppc64el|ppc64le|s390x|loong64|loongarch64|mips|mipsle|mips64|mips64el|mips64le")
});
static UNIVERSAL: LazyLock<Regex> = LazyLock::new(|| word("universal|all|noarch|any"));

static LINUX: LazyLock<Regex> = LazyLock::new(|| word("linux|linux64|linux32|ubuntu|debian|gnu"));
static WINDOWS: LazyLock<Regex> =
    LazyLock::new(|| word("windows|win|win32|win64|msvc|mingw|mingw32|mingw64"));
static MAC: LazyLock<Regex> =
    LazyLock::new(|| word("darwin|macos|mac|osx|apple|macosx|mac-os"));
static FOREIGN: LazyLock<Regex> = LazyLock::new(|| {
    word("freebsd|netbsd|openbsd|dragonfly|illumos|solaris|android|ios|wasm|wasi|wasm32|plan9|aix")
});
static MSVC: LazyLock<Regex> = LazyLock::new(|| word("msvc"));
static MUSL: LazyLock<Regex> = LazyLock::new(|| word("musl|static"));

/// Variants that are rarely what a user wants when another one exists.
static PENALTY: LazyLock<Regex> = LazyLock::new(|| word("cli|web|portable|headless|server"));
/// Never an installable build.
static EXCLUDE: LazyLock<Regex> =
    LazyLock::new(|| word("debug|dbg|dbgsym|symbols|pdb|src|source|sources|docs|doc|man|completions|sbom"));
static SETUP_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)(setup|install|installer)").unwrap()
});

/// File endings that are never installable (signatures, checksums, metadata,
/// other platforms' packages).
const IGNORED_ENDINGS: &[&str] = &[
    ".sig", ".asc", ".pem", ".crt", ".cert", ".pub", ".key", ".minisig", ".sbom", ".spdx",
    ".sha1", ".sha256", ".sha512", ".sha256sum", ".sha512sum", ".md5", ".b3", ".txt", ".json",
    ".jsonl", ".yml", ".yaml", ".xml", ".toml", ".md", ".html", ".pdf", ".blockmap", ".dmg",
    ".pkg", ".apk", ".aab", ".ipa", ".whl", ".gem", ".nupkg", ".jar", ".crate", ".vsix", ".xpi",
    ".dsym", ".dbg", ".debug", ".deb.zsync", ".appimage.zsync", ".zsync", ".tar.gz.sig", ".patch",
    ".diff", ".7z", ".rar", ".svg", ".png", ".jpg", ".ico", ".icns", ".bin.sig", ".cosign",
    ".bundle", ".att", ".intoto", ".provenance", ".so", ".dll", ".dylib", ".a", ".lib", ".h",
    ".py", ".sh", ".ps1", ".bat", ".cmd", ".js", ".lua", ".pl",
];

/// Format of an asset, judged from its file name. `None` for files that are
/// never installable (signatures, checksums, macOS images…).
pub fn classify(name: &str) -> Option<AssetKind> {
    let n = name.to_ascii_lowercase();
    let ends = |exts: &[&str]| exts.iter().any(|e| n.ends_with(e));
    if ends(&[".deb"]) {
        Some(AssetKind::Deb)
    } else if ends(&[".rpm"]) {
        Some(AssetKind::Rpm)
    } else if ends(&[".appimage"]) {
        Some(AssetKind::AppImage)
    } else if ends(&[".snap"]) {
        Some(AssetKind::Snap)
    } else if ends(&[".flatpak", ".flatpakref"]) {
        Some(AssetKind::Flatpak)
    } else if ends(&[
        ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tzst", ".tar.bz2", ".tbz2", ".tbz",
        ".tar",
    ]) {
        Some(AssetKind::Tarball)
    } else if ends(&[".zip"]) {
        Some(AssetKind::Zip)
    } else if ends(&[".msi"]) {
        Some(AssetKind::Msi)
    } else if ends(&[".msix", ".msixbundle", ".appx", ".appxbundle"]) {
        Some(AssetKind::Msix)
    } else if ends(&[".exe"]) {
        let stem = &n[..n.len() - 4];
        if SETUP_WORDS.is_match(stem) {
            Some(AssetKind::SetupExe)
        } else {
            Some(AssetKind::PortableExe)
        }
    } else if ends(IGNORED_ENDINGS) {
        None
    } else {
        // No recognised extension: a bare executable when the "extension" is
        // really part of a version or platform (`tool-1.2.0-linux-amd64`).
        let ext = n.rsplit_once('.').map(|(_, e)| e);
        match ext {
            None => Some(AssetKind::Binary),
            Some(e)
                if e.is_empty()
                    || e.len() > 6
                    || e.chars().any(|c| c.is_ascii_digit() || c == '-' || c == '_')
                    || arch_of(e).is_some()
                    || os_of(e).is_some() =>
            {
                Some(AssetKind::Binary)
            }
            Some(_) => None,
        }
    }
}

/// Architecture named in an asset file name, if any.
pub fn arch_of(name: &str) -> Option<Arch> {
    // Order matters: "x86_64" must win over "x86", "arm64" over "arm".
    if X64.is_match(name) {
        Some(Arch::X64)
    } else if ARM64.is_match(name) {
        Some(Arch::Arm64)
    } else if OTHER.is_match(name) {
        Some(Arch::Other)
    } else if X86.is_match(name) {
        Some(Arch::X86)
    } else {
        None
    }
}

/// Operating system named in an asset file name, if any.
pub fn os_of(name: &str) -> Option<OsTag> {
    if MAC.is_match(name) {
        Some(OsTag::Mac)
    } else if FOREIGN.is_match(name) {
        Some(OsTag::Foreign)
    } else if WINDOWS.is_match(name) {
        Some(OsTag::Windows)
    } else if LINUX.is_match(name) {
        Some(OsTag::Linux)
    } else {
        None
    }
}

/// An asset chosen for installation, with its format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection<'a> {
    pub asset: &'a Asset,
    pub kind: AssetKind,
}

/// Score of `asset` on `platform`, or `None` when it cannot be installed here.
fn score(asset: &Asset, kind: AssetKind, platform: Platform) -> Option<i32> {
    let mut score = kind.rank(platform.os)?;
    let name = &asset.name;
    if EXCLUDE.is_match(name) {
        return None;
    }
    let os = os_of(name).or(kind.native_os());
    match os {
        Some(tag) if tag.is(platform.os) => score += 5,
        Some(_) => return None,
        None => {}
    }
    let arch = arch_of(name);
    match arch {
        Some(a) if a == platform.arch => score += 10,
        Some(_) => return None,
        None => {}
    }
    // Archives and bare files that name neither an OS nor a CPU are usually
    // source code or data, not a build for this machine.
    let generic = matches!(kind, AssetKind::Tarball | AssetKind::Zip | AssetKind::Binary);
    if generic && os.is_none() && arch.is_none() && !UNIVERSAL.is_match(name) {
        return None;
    }
    // A Linux bare executable must name Linux or a CPU; a Windows-looking one
    // would have an .exe extension.
    if kind == AssetKind::Binary && platform.os == Os::Windows {
        return None;
    }
    if platform.os == Os::Linux && MUSL.is_match(name) {
        // Static builds run everywhere, but the glibc one is the native choice.
        score -= 2;
    }
    if PENALTY.is_match(name) {
        score -= 5;
    }
    if platform.os == Os::Windows && MSVC.is_match(name) {
        score += 1;
    }
    Some(score)
}

/// Selects the asset to install on `platform`, among the kinds for which
/// `usable` returns true (e.g. only offer Flatpak bundles when flatpak is
/// installed).
///
/// With a user `pattern`, the first asset of an installable kind whose name
/// matches it wins. Otherwise every installable asset is scored: the format
/// first (`.deb` > AppImage > … on Ubuntu, `.msi` > setup `.exe` > … on
/// Windows), then an explicit CPU / OS match; assets for another OS or CPU
/// are dropped, and variants such as `-cli` or `-portable` are de-prioritised.
pub fn select_with<'a>(
    assets: &'a [Asset],
    platform: Platform,
    pattern: Option<&Regex>,
    usable: impl Fn(AssetKind) -> bool,
) -> Option<Selection<'a>> {
    let installable = assets.iter().filter_map(|a| {
        let kind = classify(&a.name)?;
        (kind.rank(platform.os).is_some() && usable(kind)).then_some(Selection { asset: a, kind })
    });
    if let Some(re) = pattern {
        let mut matches: Vec<_> = installable.filter(|s| re.is_match(&s.asset.name)).collect();
        // Several matches: still prefer the best format for this OS.
        matches.sort_by_key(|s| std::cmp::Reverse(s.kind.rank(platform.os)));
        return matches.into_iter().next();
    }
    installable
        .filter_map(|s| Some((score(s.asset, s.kind, platform)?, s)))
        // Highest score, then shortest name (fewest extra qualifiers).
        .max_by(|(sa, a), (sb, b)| {
            sa.cmp(sb)
                .then(b.asset.name.len().cmp(&a.asset.name.len()))
        })
        .map(|(_, s)| s)
}

/// [`select_with`] with every kind usable.
pub fn select<'a>(
    assets: &'a [Asset],
    platform: Platform,
    pattern: Option<&Regex>,
) -> Option<Selection<'a>> {
    select_with(assets, platform, pattern, |_| true)
}

/// Assets that could be installed on this OS (any CPU), for display.
pub fn candidates(assets: &[Asset], platform: Platform) -> Vec<String> {
    assets
        .iter()
        .filter(|a| {
            classify(&a.name).is_some_and(|k| k.rank(platform.os).is_some())
                && !os_of(&a.name).is_some_and(|t| !t.is(platform.os))
        })
        .map(|a| a.name.clone())
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn mk(names: &[&str]) -> Vec<Asset> {
        names
            .iter()
            .map(|n| Asset {
                name: n.to_string(),
                browser_download_url: format!("https://github.com/o/r/releases/download/v1/{n}"),
                size: 1,
                digest: None,
            })
            .collect()
    }

    pub fn wordcraft_assets() -> Vec<Asset> {
        [
            "SHA256SUMS.txt",
            "wordcraft-0.8.0-freebsd-x86_64.tar.gz",
            "wordcraft-0.8.0-linux-aarch64.AppImage",
            "wordcraft-0.8.0-linux-aarch64.deb",
            "wordcraft-0.8.0-linux-aarch64.rpm",
            "wordcraft-0.8.0-linux-riscv64.deb",
            "wordcraft-0.8.0-linux-x86_64.AppImage",
            "wordcraft-0.8.0-linux-x86_64.deb",
            "wordcraft-0.8.0-linux-x86_64.rpm",
            "wordcraft-0.8.0-macos-universal.dmg",
            "wordcraft-0.8.0-windows-arm64-portable.zip",
            "wordcraft-0.8.0-windows-arm64.msi",
            "wordcraft-0.8.0-windows-x64-portable.zip",
            "wordcraft-0.8.0-windows-x64.msi",
            "wordcraft-0.8.0-windows-x86.msi",
            "wordcraft-cli-0.8.0-macos-universal.zip",
            "wordcraft-web-0.8.0.zip",
        ]
        .iter()
        .map(|n| Asset {
            name: n.to_string(),
            browser_download_url: format!(
                "https://github.com/storytold/wordcraft/releases/download/v0.8.0/{n}"
            ),
            size: 1,
            digest: None,
        })
        .collect()
    }

    const LX64: Platform = Platform {
        os: Os::Linux,
        arch: Arch::X64,
    };
    const LARM: Platform = Platform {
        os: Os::Linux,
        arch: Arch::Arm64,
    };
    const WX64: Platform = Platform {
        os: Os::Windows,
        arch: Arch::X64,
    };

    fn pick(os: Os, arch: Arch, assets: &[Asset]) -> Option<String> {
        select(assets, Platform { os, arch }, None).map(|s| s.asset.name.clone())
    }

    fn pick_kind(p: Platform, assets: &[Asset]) -> Option<(String, AssetKind)> {
        select(assets, p, None).map(|s| (s.asset.name.clone(), s.kind))
    }

    #[test]
    fn wordcraft() {
        let a = wordcraft_assets();
        assert_eq!(
            pick(Os::Linux, Arch::X64, &a).unwrap(),
            "wordcraft-0.8.0-linux-x86_64.deb"
        );
        assert_eq!(
            pick(Os::Linux, Arch::Arm64, &a).unwrap(),
            "wordcraft-0.8.0-linux-aarch64.deb"
        );
        assert_eq!(pick(Os::Linux, Arch::X86, &a), None);
        assert_eq!(
            pick(Os::Windows, Arch::X64, &a).unwrap(),
            "wordcraft-0.8.0-windows-x64.msi"
        );
        assert_eq!(
            pick(Os::Windows, Arch::Arm64, &a).unwrap(),
            "wordcraft-0.8.0-windows-arm64.msi"
        );
        assert_eq!(
            pick(Os::Windows, Arch::X86, &a).unwrap(),
            "wordcraft-0.8.0-windows-x86.msi"
        );
    }

    #[test]
    fn falls_back_to_other_formats() {
        let a = wordcraft_assets();
        // Without apt: the AppImage.
        let s = select_with(&a, LX64, None, |k| k != AssetKind::Deb).unwrap();
        assert_eq!(s.asset.name, "wordcraft-0.8.0-linux-x86_64.AppImage");
        assert_eq!(s.kind, AssetKind::AppImage);
        // Without MSI: the portable zip, never the macOS one.
        let s = select_with(&a, WX64, None, |k| k != AssetKind::Msi).unwrap();
        assert_eq!(s.asset.name, "wordcraft-0.8.0-windows-x64-portable.zip");
    }

    #[test]
    fn debian_naming_and_archless() {
        let a = mk(&["tool_1.0_amd64.deb", "tool_1.0_arm64.deb", "tool_1.0_armhf.deb"]);
        assert_eq!(
            pick(Os::Linux, Arch::X64, &a).unwrap(),
            "tool_1.0_amd64.deb"
        );
        let a = mk(&["tool.deb", "tool-cli.deb"]);
        assert_eq!(pick(Os::Linux, Arch::X64, &a).unwrap(), "tool.deb");
        let a = mk(&["Tool Setup 1.0.MSI"]);
        assert_eq!(
            pick(Os::Windows, Arch::X64, &a).unwrap(),
            "Tool Setup 1.0.MSI"
        );
    }

    #[test]
    fn rust_cli_target_triples() {
        // ripgrep-style release.
        let a = mk(&[
            "ripgrep-14.1.0-aarch64-apple-darwin.tar.gz",
            "ripgrep-14.1.0-aarch64-apple-darwin.tar.gz.sha256",
            "ripgrep-14.1.0-aarch64-unknown-linux-gnu.tar.gz",
            "ripgrep-14.1.0-armv7-unknown-linux-gnueabihf.tar.gz",
            "ripgrep-14.1.0-i686-pc-windows-msvc.zip",
            "ripgrep-14.1.0-x86_64-apple-darwin.tar.gz",
            "ripgrep-14.1.0-x86_64-pc-windows-gnu.zip",
            "ripgrep-14.1.0-x86_64-pc-windows-msvc.zip",
            "ripgrep-14.1.0-x86_64-unknown-linux-musl.tar.gz",
            "ripgrep_14.1.0-1_amd64.deb",
        ]);
        assert_eq!(
            pick_kind(LX64, &a).unwrap(),
            ("ripgrep_14.1.0-1_amd64.deb".into(), AssetKind::Deb)
        );
        assert_eq!(
            pick_kind(LARM, &a).unwrap(),
            (
                "ripgrep-14.1.0-aarch64-unknown-linux-gnu.tar.gz".into(),
                AssetKind::Tarball
            )
        );
        let s = select_with(&a, LX64, None, |k| k != AssetKind::Deb).unwrap();
        assert_eq!(s.asset.name, "ripgrep-14.1.0-x86_64-unknown-linux-musl.tar.gz");
        assert_eq!(
            pick_kind(WX64, &a).unwrap().0,
            "ripgrep-14.1.0-x86_64-pc-windows-msvc.zip"
        );
    }

    #[test]
    fn gnu_beats_musl() {
        let a = mk(&[
            "bat-v0.24.0-x86_64-unknown-linux-musl.tar.gz",
            "bat-v0.24.0-x86_64-unknown-linux-gnu.tar.gz",
        ]);
        assert_eq!(
            pick(Os::Linux, Arch::X64, &a).unwrap(),
            "bat-v0.24.0-x86_64-unknown-linux-gnu.tar.gz"
        );
    }

    #[test]
    fn go_style_names_and_bare_binaries() {
        // fzf-style release.
        let a = mk(&[
            "fzf-0.54.0-darwin_amd64.zip",
            "fzf-0.54.0-darwin_arm64.zip",
            "fzf-0.54.0-freebsd_amd64.tar.gz",
            "fzf-0.54.0-linux_amd64.tar.gz",
            "fzf-0.54.0-linux_arm64.tar.gz",
            "fzf-0.54.0-windows_amd64.zip",
            "fzf_0.54.0_checksums.txt",
        ]);
        assert_eq!(
            pick(Os::Linux, Arch::X64, &a).unwrap(),
            "fzf-0.54.0-linux_amd64.tar.gz"
        );
        assert_eq!(
            pick(Os::Windows, Arch::X64, &a).unwrap(),
            "fzf-0.54.0-windows_amd64.zip"
        );
        // Bare executables (yq / kubectl style).
        let a = mk(&[
            "yq_darwin_amd64",
            "yq_linux_amd64",
            "yq_linux_arm64",
            "yq_windows_amd64.exe",
            "checksums",
        ]);
        assert_eq!(
            pick_kind(LX64, &a).unwrap(),
            ("yq_linux_amd64".into(), AssetKind::Binary)
        );
        assert_eq!(
            pick_kind(WX64, &a).unwrap(),
            ("yq_windows_amd64.exe".into(), AssetKind::PortableExe)
        );
    }

    #[test]
    fn electron_apps() {
        // Obsidian-style release.
        let a = mk(&[
            "Obsidian-1.6.7-arm64.AppImage",
            "Obsidian-1.6.7.AppImage",
            "Obsidian-1.6.7.dmg",
            "Obsidian-1.6.7.exe",
            "obsidian-1.6.7-arm64.tar.gz",
            "obsidian-1.6.7.tar.gz",
            "obsidian_1.6.7_amd64.deb",
            "obsidian_1.6.7_amd64.snap",
            "latest.yml",
            "Obsidian.1.6.7.exe.blockmap",
        ]);
        assert_eq!(pick(Os::Linux, Arch::X64, &a).unwrap(), "obsidian_1.6.7_amd64.deb");
        let s = select_with(&a, LX64, None, |k| k != AssetKind::Deb).unwrap();
        assert_eq!(s.asset.name, "Obsidian-1.6.7.AppImage");
        let s = select_with(&a, LARM, None, |_| true).unwrap();
        assert_eq!(s.asset.name, "Obsidian-1.6.7-arm64.AppImage");
        let s = select_with(&a, LX64, None, |k| k == AssetKind::Snap).unwrap();
        assert_eq!(s.asset.name, "obsidian_1.6.7_amd64.snap");
        // A Windows exe without "setup" in its name is still found; the
        // installer type is decided after download.
        assert_eq!(pick(Os::Windows, Arch::X64, &a).unwrap(), "Obsidian-1.6.7.exe");

        // Upscayl-style: NSIS setup only on Windows.
        let a = mk(&[
            "upscayl-2.11.5-linux.AppImage",
            "upscayl-2.11.5-linux.deb",
            "upscayl-2.11.5-linux.flatpak",
            "upscayl-2.11.5-linux.rpm",
            "upscayl-2.11.5-mac.dmg",
            "upscayl-2.11.5-win.exe",
        ]);
        assert_eq!(pick(Os::Windows, Arch::X64, &a).unwrap(), "upscayl-2.11.5-win.exe");
        let s = select_with(&a, LX64, None, |k| {
            !matches!(k, AssetKind::Deb | AssetKind::AppImage)
        })
        .unwrap();
        assert_eq!(s.kind, AssetKind::Flatpak);
        // Ubuntu cannot install the .rpm.
        let s = select_with(&a, LX64, None, |k| k == AssetKind::Rpm);
        assert!(s.is_none());
    }

    #[test]
    fn windows_setup_vs_portable() {
        let a = mk(&[
            "MyApp-Setup-2.0.0.exe",
            "MyApp-2.0.0-portable.exe",
            "MyApp-2.0.0-win-x64.zip",
        ]);
        let (n, k) = pick_kind(WX64, &a).unwrap();
        assert_eq!(n, "MyApp-Setup-2.0.0.exe");
        assert_eq!(k, AssetKind::SetupExe);
        let a = mk(&["app_2.0_x64.msixbundle", "app_2.0_x64.zip"]);
        assert_eq!(pick_kind(WX64, &a).unwrap().1, AssetKind::Msix);
    }

    #[test]
    fn skips_source_and_symbols() {
        let a = mk(&[
            "tool-1.0.tar.gz",
            "tool-1.0-src.tar.gz",
            "tool-1.0-linux-x64-debug.tar.gz",
            "tool-1.0-linux-x64.tar.gz",
        ]);
        assert_eq!(
            pick(Os::Linux, Arch::X64, &a).unwrap(),
            "tool-1.0-linux-x64.tar.gz"
        );
        let a = mk(&["tool-1.0.tar.gz", "tool-1.0.zip"]);
        assert_eq!(pick(Os::Linux, Arch::X64, &a), None);
    }

    #[test]
    fn classifies() {
        use AssetKind::*;
        for (n, k) in [
            ("a.deb", Some(Deb)),
            ("a.AppImage", Some(AppImage)),
            ("a.tar.zst", Some(Tarball)),
            ("a.tgz", Some(Tarball)),
            ("a.flatpakref", Some(Flatpak)),
            ("a_1.0_amd64.snap", Some(Snap)),
            ("a.appxbundle", Some(Msix)),
            ("a-installer.exe", Some(SetupExe)),
            ("a.exe", Some(PortableExe)),
            ("tool-v1.2.3-linux-amd64", Some(Binary)),
            ("tool", Some(Binary)),
            ("SHA256SUMS", Some(Binary)),
            ("a.deb.sig", None),
            ("a.exe.blockmap", None),
            ("latest-linux.yml", None),
            ("a.dmg", None),
            ("checksums.txt", None),
            ("a.sha256", None),
        ] {
            assert_eq!(classify(n), k, "{n}");
        }
        // A file named only "SHA256SUMS" classifies as a bare file but is
        // never selected: it names no OS or CPU.
        let a = mk(&["SHA256SUMS"]);
        assert_eq!(pick(Os::Linux, Arch::X64, &a), None);
    }

    #[test]
    fn user_pattern() {
        let a = wordcraft_assets();
        let re = Regex::new("windows-x86\\.msi$").unwrap();
        assert_eq!(
            select(&a, WX64, Some(&re)).unwrap().asset.name,
            "wordcraft-0.8.0-windows-x86.msi"
        );
        // A pattern can pick any installable format, even one scored lower.
        let re = Regex::new("x86_64\\.AppImage$").unwrap();
        assert_eq!(
            select(&a, LX64, Some(&re)).unwrap().kind,
            AssetKind::AppImage
        );
    }

    #[test]
    fn arch_and_os_detection() {
        assert_eq!(arch_of("a-x86_64.deb"), Some(Arch::X64));
        assert_eq!(arch_of("a-x86.msi"), Some(Arch::X86));
        assert_eq!(arch_of("a_i386.deb"), Some(Arch::X86));
        assert_eq!(arch_of("a-riscv64.deb"), Some(Arch::Other));
        assert_eq!(arch_of("a-linux64.tar.gz"), Some(Arch::X64));
        assert_eq!(arch_of("a-armv7.tar.gz"), Some(Arch::Other));
        assert_eq!(arch_of("a.deb"), None);
        assert_eq!(os_of("x86_64-unknown-linux-gnu"), Some(OsTag::Linux));
        assert_eq!(os_of("x86_64-pc-windows-msvc"), Some(OsTag::Windows));
        assert_eq!(os_of("aarch64-apple-darwin"), Some(OsTag::Mac));
        assert_eq!(os_of("tool-freebsd-amd64"), Some(OsTag::Foreign));
        assert_eq!(os_of("tool-amd64"), None);
    }

    #[test]
    fn candidate_list() {
        let a = wordcraft_assets();
        let c = candidates(&a, LX64);
        assert!(c.contains(&"wordcraft-0.8.0-linux-x86_64.AppImage".to_string()));
        assert!(!c.iter().any(|n| n.contains("windows") || n.ends_with(".rpm")));
    }
}
