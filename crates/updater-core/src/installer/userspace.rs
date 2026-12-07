//! Installs into the user's home, without a password or UAC prompt:
//! AppImages, archives, bare executables, portable Windows apps and the
//! output of source builds.
//!
//! Every app gets its own directory (`~/.local/share/gh-release-updater/apps/<slug>`
//! on Linux, `%LOCALAPPDATA%\gh-release-updater\apps\<slug>` on Windows) that
//! is replaced as a whole on update. Commands are linked into `~/.local/bin`
//! (Linux) or the directory is added to the user's PATH (Windows); GUI apps
//! get a desktop entry or a Start Menu shortcut. Everything created is
//! recorded in the [`Manifest`] so uninstalling removes exactly that.

use crate::assets::AssetKind;
use crate::config::TrackedApp;
use crate::installed::Manifest;
use crate::{archive, Error, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Where user-space installs go.
#[derive(Debug, Clone)]
pub struct UserDirs {
    /// Parent of the per-app directories.
    pub apps: PathBuf,
    /// Directory for command links (`~/.local/bin`). Unused on Windows.
    pub bin: PathBuf,
    /// Desktop entries (`~/.local/share/applications`) or the Start Menu
    /// `Programs` folder.
    pub launchers: PathBuf,
}

impl UserDirs {
    pub fn detect() -> Result<Self> {
        #[cfg(windows)]
        {
            let local = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| Error::Installer("LOCALAPPDATA is not set".into()))?;
            let roaming = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| Error::Installer("APPDATA is not set".into()))?;
            Ok(Self {
                apps: local.join("gh-release-updater").join("apps"),
                bin: local.join("gh-release-updater").join("bin"),
                launchers: roaming.join(r"Microsoft\Windows\Start Menu\Programs"),
            })
        }
        #[cfg(not(windows))]
        {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| Error::Installer("HOME is not set".into()))?;
            let data = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".local/share"));
            Ok(Self {
                apps: data.join("gh-release-updater").join("apps"),
                bin: home.join(".local/bin"),
                launchers: data.join("applications"),
            })
        }
    }

    pub fn app_dir(&self, app: &TrackedApp) -> PathBuf {
        self.apps.join(slug(app))
    }
}

/// Directory name for an app: `owner-name`, lowercase, file-name safe.
pub fn slug(app: &TrackedApp) -> String {
    crate::download::sanitize_file_name(&app.repo.replace('/', "-")).to_ascii_lowercase()
}

/// Command name derived from an asset file name: `yq_linux_amd64` → `yq`,
/// `tool-v1.2.3-x86_64-unknown-linux-gnu` → `tool`. Falls back to the
/// repository name.
pub fn command_name(asset_name: &str, app: &TrackedApp) -> String {
    let stem = asset_name
        .strip_suffix(".exe")
        .or_else(|| asset_name.strip_suffix(".EXE"))
        .or_else(|| asset_name.strip_suffix(".AppImage"))
        .or_else(|| asset_name.strip_suffix(".appimage"))
        .unwrap_or(asset_name);
    let mut parts = Vec::new();
    for tok in stem.split(['-', '_', '.', ' ']) {
        let t = tok.to_ascii_lowercase();
        let versionish = t.starts_with(|c: char| c.is_ascii_digit())
            || (t.starts_with('v') && t[1..].starts_with(|c: char| c.is_ascii_digit()));
        if t.is_empty()
            || versionish
            || crate::assets::arch_of(&t).is_some()
            || crate::assets::os_of(&t).is_some()
            || matches!(t.as_str(), "unknown" | "pc" | "static" | "portable")
        {
            break;
        }
        parts.push(tok);
    }
    let name = parts.join("-");
    let name = if name.is_empty() {
        app.repo.split('/').nth(1).unwrap_or("app").to_string()
    } else {
        name
    };
    crate::download::sanitize_file_name(&name).to_ascii_lowercase()
}

/// Names an app's main executable is likely to have.
fn preferred_names(app: &TrackedApp) -> Vec<String> {
    let mut v = vec![
        app.repo.split('/').nth(1).unwrap_or_default().to_ascii_lowercase(),
        app.display_name().to_ascii_lowercase(),
    ];
    v.retain(|s| !s.is_empty());
    v.dedup();
    v
}

/// Helper executables shipped next to the real one (Electron, Chromium…).
fn is_helper(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let n = n.strip_suffix(".exe").unwrap_or(&n);
    matches!(
        n,
        "chrome-sandbox"
            | "chrome_crashpad_handler"
            | "crashpad_handler"
            | "update"
            | "squirrel"
            | "elevate"
            | "notification_helper"
            | "createdump"
            | "python"
            | "pip"
            | "deactivate"
    ) || n.starts_with("unins")
        || n.starts_with("activate")
        || (n.starts_with("python3") && n[7..].chars().all(|c| c.is_ascii_digit() || c == '.'))
        || (n.starts_with("pip3") && n[4..].chars().all(|c| c.is_ascii_digit() || c == '.'))
        || n.starts_with("uninstall")
        || n.ends_with("-helper")
        || n.ends_with("_helper")
}

/// Whether a file is an executable program for this OS.
fn is_program(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if cfg!(windows) {
        return name.ends_with(".exe") || name.ends_with(".cmd");
    }
    if name.ends_with(".so") || name.contains(".so.") || name.ends_with(".sh") {
        return false;
    }
    let mut head = [0u8; 4];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    let elf = n == 4 && &head == b"\x7fELF";
    #[cfg(unix)]
    let exec = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let exec = false;
    elf || (exec && n >= 2 && &head[..2] == b"#!")
}

/// Directories that never hold the program to put on PATH.
fn skip_dir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "lib" | "lib64" | "libexec" | "share" | "include" | "resources" | "locales" | "swiftshader"
            | "node_modules" | "doc" | "docs" | "man" | "completions" | "complete" | "autocomplete"
            | "plugins" | "examples" | "test" | "tests" | ".git"
    )
}

fn walk_programs(dir: &Path, depth: usize, out: &mut Vec<(usize, PathBuf)>) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if !skip_dir(&name) {
                walk_programs(&p, depth + 1, out);
            }
        } else if !is_helper(&name) && is_program(&p) {
            out.push((depth, p));
        }
    }
}

/// The programs of an installed tree to expose as commands / shortcuts.
///
/// 1. everything in a top-level `bin/` directory;
/// 2. otherwise the program named like the app, with the other programs in
///    its directory for CLI bundles;
/// 3. otherwise all programs at the shallowest level (at most 8).
pub fn find_programs(root: &Path, app: &TrackedApp) -> Vec<PathBuf> {
    let bin = root.join("bin");
    if bin.is_dir() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&bin)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                !is_helper(&p.file_name().unwrap_or_default().to_string_lossy()) && is_program(p)
            })
            .collect();
        if !v.is_empty() {
            v.sort();
            return v;
        }
    }
    let mut all = Vec::new();
    walk_programs(root, 0, &mut all);
    let names = preferred_names(app);
    let stem = |p: &Path| {
        p.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase()
    };
    let named: Vec<PathBuf> = all
        .iter()
        .filter(|(_, p)| names.iter().any(|n| stem(p) == *n))
        .map(|(_, p)| p.clone())
        .collect();
    if let Some(first) = named.first() {
        // CLI bundles ship companions next to the main program (uv + uvx,
        // ffmpeg + ffprobe); desktop apps ship helpers there instead.
        if !looks_graphical(root) {
            let dir = first.parent();
            let siblings: Vec<PathBuf> = all
                .iter()
                .filter(|(_, p)| p.parent() == dir)
                .map(|(_, p)| p.clone())
                .collect();
            if siblings.len() <= 8 {
                return siblings;
            }
        }
        return named;
    }
    let Some(min) = all.iter().map(|(d, _)| *d).min() else {
        return Vec::new();
    };
    let shallow: Vec<PathBuf> = all
        .into_iter()
        .filter(|(d, _)| *d == min)
        .map(|(_, p)| p)
        .collect();
    if shallow.len() <= 8 {
        shallow
    } else {
        Vec::new()
    }
}

/// Whether a tree looks like a desktop (GUI) application rather than a CLI tool.
fn looks_graphical(root: &Path) -> bool {
    ["resources/app.asar", "icudtl.dat", "libffmpeg.so", "resources.pak", "chrome_100_percent.pak"]
        .iter()
        .any(|p| root.join(p).exists())
}

/// Largest PNG / SVG icon in `root` whose name mentions the app or "icon".
#[cfg(not(windows))]
fn find_icon(root: &Path, app: &TrackedApp) -> Option<PathBuf> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > 6 {
            return;
        }
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, depth + 1, out);
            } else if p
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("png") || x.eq_ignore_ascii_case("svg"))
            {
                out.push(p);
            }
        }
    }
    let mut all = Vec::new();
    walk(root, 0, &mut all);
    let names = preferred_names(app);
    all.into_iter()
        .filter(|p| {
            let s = p
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            s.contains("icon") || names.iter().any(|n| s.contains(n.as_str()))
        })
        .max_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
}

/// Moves a fully prepared `staging` directory into place as `dest`,
/// replacing the previous version only once the new one is complete.
pub fn swap_in(staging: &Path, dest: &Path) -> Result<()> {
    let old = dest.with_extension("old");
    if old.exists() {
        std::fs::remove_dir_all(&old)?;
    }
    if dest.exists() {
        std::fs::rename(dest, &old).map_err(|e| {
            Error::Installer(format!(
                "cannot replace {} (is the app still running?): {e}",
                dest.display()
            ))
        })?;
    }
    if let Err(e) = std::fs::rename(staging, dest) {
        if old.exists() {
            let _ = std::fs::rename(&old, dest);
        }
        return Err(e.into());
    }
    if old.exists() {
        let _ = std::fs::remove_dir_all(&old);
    }
    Ok(())
}

/// A fresh, empty staging directory next to `dest` (same file system, so
/// [`swap_in`] is a rename).
pub fn staging_dir(dest: &Path) -> Result<PathBuf> {
    let staging = dest.with_extension("new");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging)?;
    Ok(staging)
}

/// Removes what a previous installation created outside its root, so links
/// and launchers can be recreated for the new version.
fn remove_integration(prev: &Manifest, on_line: &mut dyn FnMut(String)) {
    for f in &prev.files {
        if std::fs::symlink_metadata(f).is_ok() {
            if let Err(e) = std::fs::remove_file(f) {
                on_line(format!("Could not remove {}: {e}", f.display()));
            }
        }
    }
    #[cfg(windows)]
    if let Some(dir) = &prev.path_entry {
        if let Err(e) = windows_env::remove_from_path(dir) {
            on_line(format!("Could not update PATH: {e}"));
        }
    }
}

/// Exposes the programs of an installed tree: command links / PATH entry
/// and a launcher for GUI apps. Fills `manifest.files`, `commands` and
/// `path_entry`.
pub fn integrate(
    root: &Path,
    app: &TrackedApp,
    dirs: &UserDirs,
    graphical: Option<bool>,
    manifest: &mut Manifest,
    on_line: &mut dyn FnMut(String),
) -> Result<()> {
    let programs = find_programs(root, app);
    if programs.is_empty() {
        on_line(format!(
            "No program found in {}; nothing was added to PATH or the menu.",
            root.display()
        ));
        return Ok(());
    }
    let graphical = graphical.unwrap_or_else(|| looks_graphical(root));

    #[cfg(not(windows))]
    {
        std::fs::create_dir_all(&dirs.bin)?;
        for p in &programs {
            ensure_executable(p)?;
            let file = p.file_name().unwrap().to_string_lossy().to_string();
            // `yq_linux_amd64` inside an archive becomes the command `yq`.
            let name = if crate::assets::os_of(&file).is_some() || crate::assets::arch_of(&file).is_some() {
                command_name(&file, app)
            } else {
                file
            };
            let link = dirs.bin.join(&name);
            if link_command(p, &link, dirs, on_line)? {
                manifest.files.push(link);
                manifest.commands.push(name.clone());
            }
        }
        if !path_contains(&dirs.bin) {
            on_line(format!(
                "Note: {} is not on your PATH yet; log out and back in (Ubuntu adds it when it exists).",
                dirs.bin.display()
            ));
        }
        // Desktop entries shipped by the app (source builds install them under share/).
        let shipped = root.join("share/applications");
        let mut has_launcher = false;
        if shipped.is_dir() {
            std::fs::create_dir_all(&dirs.launchers)?;
            for e in std::fs::read_dir(&shipped)?.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "desktop") {
                    let link = dirs.launchers.join(e.file_name());
                    if link_command(&p, &link, dirs, on_line)? {
                        manifest.files.push(link);
                        has_launcher = true;
                    }
                }
            }
        }
        if graphical && !has_launcher {
            let main = main_program(&programs, app);
            let icon = find_icon(root, app);
            let entry = desktop_entry(app, &main, icon.as_deref(), None, None);
            let path = write_desktop_entry(dirs, app, &entry)?;
            manifest.files.push(path);
        }
        refresh_desktop_database(&dirs.launchers);
    }

    #[cfg(windows)]
    {
        let _ = graphical;
        let (gui, console): (Vec<&PathBuf>, Vec<&PathBuf>) = programs
            .iter()
            .partition(|p| pe_subsystem(p) == Some(PE_GUI));
        if !console.is_empty() {
            let dir = console[0].parent().unwrap_or(root).to_path_buf();
            match windows_env::add_to_path(&dir) {
                Ok(true) => {
                    on_line(format!(
                        "Added {} to your PATH (open a new terminal to use it).",
                        dir.display()
                    ));
                    manifest.path_entry = Some(dir.clone());
                }
                Ok(false) => manifest.path_entry = None,
                Err(e) => on_line(format!("Could not add {} to PATH: {e}", dir.display())),
            }
            for p in &console {
                manifest
                    .commands
                    .push(p.file_stem().unwrap_or_default().to_string_lossy().to_string());
            }
        }
        if !gui.is_empty() {
            let gui: Vec<PathBuf> = gui.into_iter().cloned().collect();
            let main = main_program(&gui, app);
            let lnk = dirs.launchers.join(format!(
                "{}.lnk",
                crate::download::sanitize_file_name(app.display_name())
            ));
            std::fs::create_dir_all(&dirs.launchers)?;
            windows_env::create_shortcut(&lnk, &main, app.display_name())?;
            on_line(format!("Created Start Menu shortcut {}", lnk.display()));
            manifest.files.push(lnk);
        }
    }
    Ok(())
}

fn main_program(programs: &[PathBuf], app: &TrackedApp) -> PathBuf {
    let names = preferred_names(app);
    programs
        .iter()
        .find(|p| {
            let s = p
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            names.contains(&s)
        })
        .unwrap_or(&programs[0])
        .clone()
}

#[cfg(unix)]
fn ensure_executable(p: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perm = std::fs::metadata(p)?.permissions();
    if perm.mode() & 0o111 == 0 {
        perm.set_mode(perm.mode() | 0o755);
        std::fs::set_permissions(p, perm)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_executable(_: &Path) -> Result<()> {
    Ok(())
}

/// Creates the symlink `link -> target` unless something that is not ours
/// is already there. Returns whether the link was created.
#[cfg(unix)]
fn link_command(
    target: &Path,
    link: &Path,
    dirs: &UserDirs,
    on_line: &mut dyn FnMut(String),
) -> Result<bool> {
    if let Ok(meta) = std::fs::symlink_metadata(link) {
        let ours = meta.file_type().is_symlink()
            && std::fs::read_link(link).is_ok_and(|t| t.starts_with(&dirs.apps));
        if !ours {
            on_line(format!(
                "{} already exists and was not installed by this app; left unchanged.",
                link.display()
            ));
            return Ok(false);
        }
        std::fs::remove_file(link)?;
    }
    std::os::unix::fs::symlink(target, link)?;
    on_line(format!("Linked {} -> {}", link.display(), target.display()));
    Ok(true)
}

#[cfg(not(windows))]
fn path_contains(dir: &Path) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir))
}

/// Quotes a path for a desktop entry `Exec` key.
#[cfg(not(windows))]
fn exec_quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out.replace('%', "%%")
}

/// Fields kept from a desktop entry shipped inside an AppImage.
#[derive(Debug, Default, Clone)]
pub struct DesktopInfo {
    pub name: Option<String>,
    pub comment: Option<String>,
    pub categories: Option<String>,
    pub mime_type: Option<String>,
    pub startup_wm_class: Option<String>,
    pub exec_args: Option<String>,
    pub terminal: Option<String>,
}

impl DesktopInfo {
    pub fn parse(text: &str) -> Self {
        let mut info = Self::default();
        let mut in_main = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_main = line == "[Desktop Entry]";
                continue;
            }
            if !in_main {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = Some(v.trim().to_string());
            match k.trim() {
                "Name" => info.name = v,
                "Comment" => info.comment = v,
                "Categories" => info.categories = v,
                "MimeType" => info.mime_type = v,
                "StartupWMClass" => info.startup_wm_class = v,
                "Terminal" => info.terminal = v,
                "Exec" => {
                    // Keep the field codes / arguments after the program.
                    let rest = v.as_deref().unwrap_or_default();
                    let args = if let Some(stripped) = rest.strip_prefix('"') {
                        stripped.split_once('"').map(|(_, a)| a.trim().to_string())
                    } else {
                        rest.split_once(' ').map(|(_, a)| a.trim().to_string())
                    };
                    info.exec_args = args.filter(|a| !a.is_empty());
                }
                _ => {}
            }
        }
        info
    }
}

#[cfg(not(windows))]
pub fn desktop_entry(
    app: &TrackedApp,
    program: &Path,
    icon: Option<&Path>,
    info: Option<&DesktopInfo>,
    env: Option<&str>,
) -> String {
    let info = info.cloned().unwrap_or_default();
    let clean = |s: &str| s.replace(['\n', '\r'], " ");
    let mut exec = String::new();
    if let Some(env) = env {
        exec.push_str("env ");
        exec.push_str(env);
        exec.push(' ');
    }
    exec.push_str(&exec_quote(program));
    exec.push(' ');
    exec.push_str(info.exec_args.as_deref().unwrap_or("%U"));
    let mut s = String::from("[Desktop Entry]\nType=Application\n");
    s += &format!(
        "Name={}\n",
        clean(info.name.as_deref().unwrap_or(app.display_name()))
    );
    s += &format!(
        "Comment={}\n",
        clean(
            info.comment
                .as_deref()
                .unwrap_or(&format!("Installed from github.com/{}", app.repo))
        )
    );
    s += &format!("Exec={}\n", clean(&exec));
    s += &format!(
        "Icon={}\n",
        icon.map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "application-x-executable".into())
    );
    s += &format!(
        "Terminal={}\n",
        info.terminal.as_deref().unwrap_or("false")
    );
    s += &format!(
        "Categories={}\n",
        clean(info.categories.as_deref().unwrap_or("Utility;"))
    );
    if let Some(m) = &info.mime_type {
        s += &format!("MimeType={}\n", clean(m));
    }
    if let Some(w) = &info.startup_wm_class {
        s += &format!("StartupWMClass={}\n", clean(w));
    }
    s += "X-GhReleaseUpdater=true\n";
    s
}

#[cfg(not(windows))]
fn write_desktop_entry(dirs: &UserDirs, app: &TrackedApp, entry: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(&dirs.launchers)?;
    let path = dirs
        .launchers
        .join(format!("gh-release-updater-{}.desktop", slug(app)));
    std::fs::write(&path, entry)?;
    Ok(path)
}

#[cfg(not(windows))]
fn refresh_desktop_database(dir: &Path) {
    if let Some(cmd) = super::which("update-desktop-database") {
        let _ = std::process::Command::new(cmd)
            .arg(dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Removes everything a user-space installation created.
pub fn uninstall(manifest: &Manifest, dirs: &UserDirs, on_line: &mut dyn FnMut(String)) -> Result<()> {
    remove_integration(manifest, on_line);
    if let Some(root) = &manifest.root {
        // Only ever delete inside our own apps directory.
        if !root.starts_with(&dirs.apps) || root == &dirs.apps {
            return Err(Error::Installer(format!(
                "refusing to delete {}: not an app directory of this application",
                root.display()
            )));
        }
        if root.exists() {
            std::fs::remove_dir_all(root).map_err(|e| {
                Error::Installer(format!(
                    "could not delete {} (is the app still running?): {e}",
                    root.display()
                ))
            })?;
            on_line(format!("Deleted {}", root.display()));
        }
    }
    #[cfg(not(windows))]
    refresh_desktop_database(&dirs.launchers);
    Ok(())
}

/// Installs an archive, bare executable, portable exe or AppImage.
#[allow(clippy::too_many_arguments)]
pub async fn install(
    file: &Path,
    kind: AssetKind,
    asset_name: &str,
    app: &TrackedApp,
    version: &str,
    dirs: &UserDirs,
    prev: Option<&Manifest>,
    on_line: &mut (dyn FnMut(String) + Send),
) -> Result<Manifest> {
    let dest = dirs.app_dir(app);
    std::fs::create_dir_all(&dirs.apps)?;
    let staging = staging_dir(&dest)?;
    let mut manifest = Manifest::new(kind, version);
    let mut graphical = None;
    #[cfg_attr(windows, allow(unused_mut))]
    let mut appimage_desktop: Option<(DesktopInfo, Option<PathBuf>)> = None;

    let prepared: Result<()> = async {
        match kind {
            AssetKind::Tarball | AssetKind::Zip => {
                on_line(format!("Extracting {asset_name}…"));
                let (f, s) = (file.to_path_buf(), staging.clone());
                tokio::task::spawn_blocking(move || archive::extract(&f, &s))
                    .await
                    .map_err(|e| Error::Installer(e.to_string()))??;
            }
            AssetKind::Binary | AssetKind::PortableExe => {
                let mut name = command_name(asset_name, app);
                if kind == AssetKind::PortableExe {
                    name.push_str(".exe");
                }
                let bin = if cfg!(windows) { staging.clone() } else { staging.join("bin") };
                std::fs::create_dir_all(&bin)?;
                std::fs::copy(file, bin.join(&name))?;
                ensure_executable(&bin.join(&name))?;
            }
            AssetKind::AppImage => {
                let name = format!("{}.AppImage", command_name(asset_name, app));
                let target = staging.join(&name);
                std::fs::copy(file, &target)?;
                ensure_executable(&target)?;
                graphical = Some(true);
                #[cfg(not(windows))]
                {
                    appimage_desktop = Some(appimage_metadata(&target, &staging, on_line).await);
                }
            }
            other => {
                return Err(Error::Installer(format!(
                    "{} is not a user-space format",
                    other.label()
                )))
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = prepared {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }

    if let Some(prev) = prev {
        remove_integration(prev, on_line);
    }
    swap_in(&staging, &dest)?;
    on_line(format!("Installed into {}", dest.display()));
    manifest.root = Some(dest.clone());

    if kind == AssetKind::AppImage {
        #[cfg(not(windows))]
        integrate_appimage(&dest, app, dirs, appimage_desktop, &mut manifest, on_line)?;
        #[cfg(windows)]
        let _ = appimage_desktop;
    } else {
        integrate(&dest, app, dirs, graphical, &mut manifest, on_line)?;
    }
    Ok(manifest)
}

/// Pulls the desktop entry and icon out of an AppImage (best effort; the
/// AppImage is run with `--appimage-extract`, which does not need FUSE).
#[cfg(not(windows))]
async fn appimage_metadata(
    appimage: &Path,
    dest: &Path,
    on_line: &mut (dyn FnMut(String) + Send),
) -> (DesktopInfo, Option<PathBuf>) {
    let Ok(tmp) = tempfile::tempdir() else {
        return (DesktopInfo::default(), None);
    };
    let extract = |pattern: String| {
        let mut cmd = tokio::process::Command::new(appimage);
        cmd.arg("--appimage-extract")
            .arg(pattern)
            .current_dir(tmp.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(60), cmd.status()).await;
        }
    };
    extract("*.desktop".into()).await;
    let root = tmp.path().join("squashfs-root");
    let desktop = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "desktop"));
    let Some(desktop) = desktop else {
        on_line("No desktop entry found inside the AppImage; using defaults.".into());
        return (DesktopInfo::default(), None);
    };
    let text = std::fs::read_to_string(&desktop).unwrap_or_default();
    let info = DesktopInfo::parse(&text);
    let icon_name = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("Icon="))
        .map(|s| s.trim().to_string());
    let mut icon = None;
    if let Some(name) = icon_name.filter(|n| !n.contains('/') && !n.is_empty()) {
        for ext in ["png", "svg"] {
            extract(format!("{name}.{ext}")).await;
            let src = root.join(format!("{name}.{ext}"));
            // The icon at the AppDir root may be a link into usr/share/icons.
            let real = std::fs::canonicalize(&src).ok().filter(|p| p.starts_with(&root));
            if let Some(real) = real {
                if real != src {
                    if let Ok(rel) = real.strip_prefix(&root) {
                        extract(rel.to_string_lossy().to_string()).await;
                    }
                }
                let target = dest.join(format!("icon.{ext}"));
                if std::fs::copy(&real, &target).is_ok() {
                    icon = Some(target);
                    break;
                }
            }
        }
    }
    (info, icon)
}

/// Whether the FUSE 2 library AppImages need is installed.
#[cfg(not(windows))]
fn has_libfuse2() -> bool {
    [
        "/usr/lib/x86_64-linux-gnu/libfuse.so.2",
        "/lib/x86_64-linux-gnu/libfuse.so.2",
        "/usr/lib/aarch64-linux-gnu/libfuse.so.2",
        "/lib/aarch64-linux-gnu/libfuse.so.2",
        "/usr/lib64/libfuse.so.2",
        "/usr/lib/libfuse.so.2",
    ]
    .iter()
    .any(|p| Path::new(p).exists())
}

#[cfg(not(windows))]
fn integrate_appimage(
    root: &Path,
    app: &TrackedApp,
    dirs: &UserDirs,
    desktop: Option<(DesktopInfo, Option<PathBuf>)>,
    manifest: &mut Manifest,
    on_line: &mut dyn FnMut(String),
) -> Result<()> {
    let image = std::fs::read_dir(root)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "AppImage"))
        .ok_or_else(|| Error::Installer("AppImage missing after install".into()))?;
    let (info, icon) = desktop.unwrap_or_default();
    // Without libfuse2 (not installed by default since Ubuntu 22.04) an
    // AppImage can still run by extracting itself first.
    let env = if has_libfuse2() {
        None
    } else {
        on_line(
            "libfuse2 is not installed: the app will start in extract-and-run mode \
             (slower start). Install it with: sudo apt install libfuse2t64 (or libfuse2)"
                .into(),
        );
        Some("APPIMAGE_EXTRACT_AND_RUN=1")
    };
    std::fs::create_dir_all(&dirs.bin)?;
    let cmd = image.file_stem().unwrap().to_string_lossy().to_string();
    let link = dirs.bin.join(&cmd);
    if link_command(&image, &link, dirs, on_line)? {
        manifest.files.push(link);
        manifest.commands.push(cmd);
    }
    let entry = desktop_entry(app, &image, icon.as_deref(), Some(&info), env);
    let path = write_desktop_entry(dirs, app, &entry)?;
    on_line(format!("Added {} to the applications menu", path.display()));
    manifest.files.push(path);
    refresh_desktop_database(&dirs.launchers);
    Ok(())
}

pub const PE_GUI: u16 = 2;
pub const PE_CONSOLE: u16 = 3;

/// Subsystem of a PE executable (2 = GUI, 3 = console).
pub fn pe_subsystem(path: &Path) -> Option<u16> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 4096];
    let n = f.read(&mut buf).ok()?;
    pe_subsystem_bytes(&buf[..n])
}

pub fn pe_subsystem_bytes(b: &[u8]) -> Option<u16> {
    if b.len() < 0x40 || &b[..2] != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(b[0x3c..0x40].try_into().ok()?) as usize;
    if b.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    // Optional header starts after the 4-byte signature and 20-byte COFF header;
    // Subsystem is at offset 68 in both PE32 and PE32+.
    let off = pe + 24 + 68;
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

#[cfg(windows)]
pub(crate) mod windows_env {
    use crate::{Error, Result};
    use std::path::Path;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::{RegKey, RegValue};

    fn broadcast() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
        };
        let env: Vec<u16> = "Environment\0".encode_utf16().collect();
        // SAFETY: `env` is a live NUL-terminated buffer for the duration of the call.
        unsafe {
            let mut res = 0usize;
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                2000,
                &mut res,
            );
        }
    }

    fn read_path(key: &RegKey) -> (String, bool) {
        match key.get_raw_value("Path") {
            Ok(v) => {
                let expand = v.vtype == winreg::enums::REG_EXPAND_SZ;
                let s: String = String::from_utf16_lossy(
                    &v.bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect::<Vec<_>>(),
                )
                .trim_end_matches('\0')
                .to_string();
                (s, expand)
            }
            Err(_) => (String::new(), true),
        }
    }

    fn write_path(key: &RegKey, value: &str, expand: bool) -> Result<()> {
        let mut bytes: Vec<u8> = value
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(|u| u.to_le_bytes())
            .collect();
        bytes.shrink_to_fit();
        key.set_raw_value(
            "Path",
            &RegValue {
                vtype: if expand {
                    winreg::enums::REG_EXPAND_SZ
                } else {
                    winreg::enums::REG_SZ
                },
                bytes,
            },
        )
        .map_err(|e| Error::Installer(format!("cannot update PATH: {e}")))
    }

    /// Appends `dir` to the user PATH. Returns false if it was already there.
    pub fn add_to_path(dir: &Path) -> Result<bool> {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
            .map_err(|e| Error::Installer(format!("cannot open the user environment: {e}")))?;
        let (path, expand) = read_path(&key);
        let d = dir.to_string_lossy().to_string();
        if path.split(';').any(|p| p.eq_ignore_ascii_case(&d)) {
            return Ok(false);
        }
        let new = if path.is_empty() {
            d
        } else {
            format!("{};{d}", path.trim_end_matches(';'))
        };
        write_path(&key, &new, expand)?;
        broadcast();
        Ok(true)
    }

    pub fn remove_from_path(dir: &Path) -> Result<()> {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
            .map_err(|e| Error::Installer(format!("cannot open the user environment: {e}")))?;
        let (path, expand) = read_path(&key);
        let d = dir.to_string_lossy().to_string();
        let kept: Vec<&str> = path
            .split(';')
            .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case(&d))
            .collect();
        write_path(&key, &kept.join(";"), expand)?;
        broadcast();
        Ok(())
    }

    /// Quotes a string for a single-quoted PowerShell literal.
    pub fn ps_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', "''"))
    }

    pub fn create_shortcut(lnk: &Path, target: &Path, description: &str) -> Result<()> {
        let script = format!(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath={}; $s.WorkingDirectory={}; $s.Description={}; $s.Save()",
            ps_quote(&lnk.to_string_lossy()),
            ps_quote(&target.to_string_lossy()),
            ps_quote(&target.parent().unwrap_or(target).to_string_lossy()),
            ps_quote(description),
        );
        let status = super::super::powershell_command(&script)
            .status()
            .map_err(|e| Error::Installer(format!("cannot run PowerShell: {e}")))?;
        if !status.success() {
            return Err(Error::Installer("could not create the Start Menu shortcut".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(root: &Path) -> UserDirs {
        UserDirs {
            apps: root.join("apps"),
            bin: root.join("bin"),
            launchers: root.join("applications"),
        }
    }

    #[test]
    fn command_names() {
        let app = TrackedApp::new("mikefarah/yq").unwrap();
        assert_eq!(command_name("yq_linux_amd64", &app), "yq");
        assert_eq!(command_name("tool-v1.2.3-x86_64-unknown-linux-gnu", &app), "tool");
        assert_eq!(command_name("yq_windows_amd64.exe", &app), "yq");
        assert_eq!(command_name("My App-1.0.AppImage", &app), "my-app");
        assert_eq!(command_name("v1.0-linux", &app), "yq");
    }

    #[test]
    fn pe_subsystem_parsing() {
        let mut b = vec![0u8; 512];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        b[0x80 + 24 + 68..0x80 + 24 + 70].copy_from_slice(&PE_GUI.to_le_bytes());
        assert_eq!(pe_subsystem_bytes(&b), Some(PE_GUI));
        assert_eq!(pe_subsystem_bytes(b"not a pe"), None);
    }

    #[test]
    fn desktop_info() {
        let i = DesktopInfo::parse(
            "[Desktop Entry]\nName=Obsidian\nExec=AppRun --no-sandbox %U\nCategories=Office;\n[Desktop Action New]\nName=Other\n",
        );
        assert_eq!(i.name.as_deref(), Some("Obsidian"));
        assert_eq!(i.exec_args.as_deref(), Some("--no-sandbox %U"));
        assert_eq!(i.categories.as_deref(), Some("Office;"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installs_updates_and_uninstalls_an_archive() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let d = dirs(tmp.path());
        let app = TrackedApp::new("junegunn/fzf").unwrap();

        // Archive with the program at the top and a helper script.
        let make = |version: &str| {
            let a = tmp.path().join(format!("fzf-{version}-linux_amd64.tar.gz"));
            let f = std::fs::File::create(&a).unwrap();
            let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
            let mut b = tar::Builder::new(gz);
            for (name, data, mode) in [
                ("fzf", &b"\x7fELF-binary"[..], 0o755),
                ("LICENSE", &b"MIT"[..], 0o644),
                ("install.sh", &b"#!/bin/sh"[..], 0o755),
            ] {
                let mut h = tar::Header::new_gnu();
                h.set_size(data.len() as u64);
                h.set_mode(mode);
                h.set_cksum();
                b.append_data(&mut h, name, data).unwrap();
            }
            b.into_inner().unwrap().finish().unwrap();
            a
        };
        let mut log = Vec::new();
        let mut on_line = |l: String| log.push(l);

        let a1 = make("0.54.0");
        let m1 = install(&a1, AssetKind::Tarball, "fzf-0.54.0-linux_amd64.tar.gz", &app, "v0.54.0", &d, None, &mut on_line)
            .await
            .unwrap();
        let root = d.app_dir(&app);
        assert_eq!(m1.root.as_deref(), Some(root.as_path()));
        let link = d.bin.join("fzf");
        assert_eq!(std::fs::read_link(&link).unwrap(), root.join("fzf"));
        assert_eq!(m1.commands, ["fzf"]);
        assert!(!d.bin.join("install.sh").exists());
        assert_eq!(
            std::fs::metadata(root.join("fzf")).unwrap().permissions().mode() & 0o111,
            0o111
        );

        // A command that is not ours is never replaced.
        std::fs::write(d.bin.join("other"), "x").unwrap();

        let a2 = make("0.55.0");
        let m2 = install(&a2, AssetKind::Tarball, "fzf-0.55.0-linux_amd64.tar.gz", &app, "v0.55.0", &d, Some(&m1), &mut on_line)
            .await
            .unwrap();
        assert_eq!(m2.version, "v0.55.0");
        assert!(link.exists());
        assert!(!root.with_extension("old").exists());
        assert!(!root.with_extension("new").exists());

        uninstall(&m2, &d, &mut on_line).unwrap();
        assert!(!root.exists());
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(d.bin.join("other").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installs_bare_binary_and_refuses_foreign_links() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dirs(tmp.path());
        let app = TrackedApp::new("mikefarah/yq").unwrap();
        let f = tmp.path().join("yq_linux_amd64");
        std::fs::write(&f, b"\x7fELFxx").unwrap();
        std::fs::create_dir_all(&d.bin).unwrap();
        std::fs::write(d.bin.join("yq"), "mine").unwrap();
        let mut log = Vec::new();
        let m = install(&f, AssetKind::Binary, "yq_linux_amd64", &app, "v4", &d, None, &mut |l| log.push(l))
            .await
            .unwrap();
        assert!(m.files.is_empty(), "existing ~/.local/bin/yq must not be replaced");
        assert!(log.iter().any(|l| l.contains("already exists")));
        assert_eq!(std::fs::read_to_string(d.bin.join("yq")).unwrap(), "mine");
        assert!(d.app_dir(&app).join("bin/yq").is_file());
    }

    #[test]
    fn refuses_to_delete_outside_apps() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dirs(tmp.path());
        let mut m = Manifest::new(AssetKind::Tarball, "v1");
        m.root = Some(tmp.path().to_path_buf());
        assert!(uninstall(&m, &d, &mut |_| {}).is_err());
        assert!(tmp.path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_cli_companions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let app = TrackedApp::new("astral-sh/uv").unwrap();
        for n in ["uv", "uvx"] {
            let p = tmp.path().join(n);
            std::fs::write(&p, b"\x7fELF").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(tmp.path().join("README.md"), b"").unwrap();
        assert_eq!(
            find_programs(tmp.path(), &app),
            [tmp.path().join("uv"), tmp.path().join("uvx")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn finds_electron_main_program() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let app = TrackedApp::new("obsidianmd/obsidian-releases").unwrap();
        let mut app = app;
        app.name = Some("Obsidian".into());
        for n in ["obsidian", "chrome-sandbox", "chrome_crashpad_handler", "libffmpeg.so"] {
            let p = tmp.path().join(n);
            std::fs::write(&p, b"\x7fELF").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir_all(tmp.path().join("resources")).unwrap();
        std::fs::write(tmp.path().join("resources/app.asar"), b"").unwrap();
        assert_eq!(find_programs(tmp.path(), &app), [tmp.path().join("obsidian")]);
        assert!(looks_graphical(tmp.path()));
    }
}
