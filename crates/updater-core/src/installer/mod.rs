//! Runs a downloaded installer (or an uninstall), in the foreground.
//!
//! * `.deb`: `pkexec apt-get install` (polkit password dialog).
//! * `.msi`: `msiexec /i` started with the `runas` verb (UAC prompt).
//! * snap: `pkexec snap install --dangerous`; Flatpak: `flatpak install --user`.
//! * Windows setup programs: run silently when NSIS / Inno / Burn / Squirrel is
//!   recognised; MSIX: `Add-AppxPackage`.
//! * AppImages, archives, bare and portable executables: unpacked into the
//!   user's home by [`userspace`], no elevation.
//! * Install scripts ([`run_script`]): `sh install.sh` / `powershell -File
//!   install.ps1`, run as the current user without elevation.
//!
//! Every install except an install script writes a [`Manifest`], which drives
//! version detection and uninstall.

use crate::assets::AssetKind;
use crate::config::{MsiUi, TrackedApp};
use crate::installed::Manifest;
use crate::{Error, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[cfg(target_os = "linux")]
mod linux;
pub mod userspace;
#[cfg(windows)]
mod windows;

pub use userspace::UserDirs;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    Installed,
    InstalledRebootRequired,
    Uninstalled,
    UninstalledRebootRequired,
    /// The user dismissed the password / UAC prompt or the installer UI.
    Cancelled,
    Failed {
        code: Option<i32>,
        message: String,
    },
}

impl Outcome {
    pub fn installed(&self) -> bool {
        matches!(self, Outcome::Installed | Outcome::InstalledRebootRequired)
    }
    pub fn uninstalled(&self) -> bool {
        matches!(self, Outcome::Uninstalled | Outcome::UninstalledRebootRequired)
    }
}

#[derive(Clone, Copy)]
pub struct Options<'a> {
    pub msi_ui: MsiUi,
    /// Directory for installer logs (Windows MSI log).
    pub log_dir: &'a Path,
    /// Directory holding one install [`Manifest`] per app.
    pub manifests: &'a Path,
}

/// Program `cmd` on PATH (with `.exe` on Windows).
pub fn which(cmd: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|d| {
            if cfg!(windows) {
                vec![d.join(format!("{cmd}.exe")), d.join(format!("{cmd}.cmd")), d.join(cmd)]
            } else {
                vec![d.join(cmd)]
            }
        })
        .find(|p| p.is_file())
}

/// A hidden, non-interactive PowerShell running `script`.
#[cfg(windows)]
pub(crate) fn powershell_command(script: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script]);
    cmd.creation_flags(0x0800_0000);
    cmd
}

/// Whether this machine can install `kind` right now (the tool it needs is
/// present). Used to skip, e.g., Flatpak bundles when flatpak is missing.
pub fn kind_usable(kind: AssetKind) -> bool {
    match kind {
        AssetKind::Deb => cfg!(target_os = "linux") && which("apt-get").is_some() && which("pkexec").is_some(),
        AssetKind::Snap => cfg!(target_os = "linux") && which("snap").is_some() && which("pkexec").is_some(),
        AssetKind::Flatpak => cfg!(target_os = "linux") && which("flatpak").is_some(),
        AssetKind::Rpm => false,
        _ => true,
    }
}

/// What to install.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub file: &'a Path,
    pub kind: AssetKind,
    pub asset_name: &'a str,
    pub app: &'a TrackedApp,
    /// Release tag being installed.
    pub version: &'a str,
}

/// Installs `req.file`. `on_line` receives installer output lines as they
/// appear. On success the install manifest is saved and returned.
pub async fn install(
    req: Request<'_>,
    opts: Options<'_>,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<(Outcome, Option<Manifest>)> {
    let prev = Manifest::load(opts.manifests, req.app.id);
    let mut manifest = Manifest::new(req.kind, req.version);
    let outcome = match req.kind {
        AssetKind::AppImage
        | AssetKind::Tarball
        | AssetKind::Zip
        | AssetKind::Binary
        | AssetKind::PortableExe => {
            let dirs = UserDirs::detect()?;
            let mut on_line = on_line;
            manifest = userspace::install(
                req.file,
                req.kind,
                req.asset_name,
                req.app,
                req.version,
                &dirs,
                prev.as_ref().filter(|p| p.root.is_some()),
                &mut on_line,
            )
            .await?;
            Outcome::Installed
        }
        #[cfg(target_os = "linux")]
        AssetKind::Deb => {
            manifest.package = crate::detect::deb_package_name(req.file).await;
            linux::install_deb(req.file, on_line).await?
        }
        #[cfg(target_os = "linux")]
        AssetKind::Snap => {
            let (o, name) = linux::install_snap(req.file, on_line).await?;
            manifest.package = name;
            o
        }
        #[cfg(target_os = "linux")]
        AssetKind::Flatpak => {
            let previous = prev.as_ref().and_then(|p| p.package.as_deref());
            let (o, id) = linux::install_flatpak(req.file, previous, on_line).await?;
            manifest.package = id;
            o
        }
        #[cfg(windows)]
        AssetKind::Msi => windows::install_msi(req.file, opts, on_line).await?,
        #[cfg(windows)]
        AssetKind::SetupExe => {
            // A file classified as portable may still be a setup program; the
            // bytes decide (handled below). Here it is known to be a setup.
            install_windows_setup(req, &mut manifest, on_line).await?
        }
        #[cfg(windows)]
        AssetKind::Msix => {
            let (o, name) = windows::install_msix(req.file, on_line).await?;
            manifest.package = name;
            o
        }
        other => {
            let _ = on_line;
            return Err(Error::Installer(format!(
                "a {} cannot be installed on this system",
                other.label()
            )));
        }
    };
    if outcome.installed() {
        // A previous install of another kind (e.g. an AppImage replaced by a
        // .deb) leaves its files behind otherwise.
        if let Some(prev) = prev.filter(|p| p.root.is_some() && manifest.root.is_none()) {
            if let Ok(dirs) = UserDirs::detect() {
                let _ = userspace::uninstall(&prev, &dirs, &mut |_| {});
            }
        }
        manifest.save(opts.manifests, req.app.id)?;
        return Ok((outcome, Some(manifest)));
    }
    Ok((outcome, None))
}

#[cfg(windows)]
async fn install_windows_setup(
    req: Request<'_>,
    manifest: &mut Manifest,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    let before = tokio::task::spawn_blocking(crate::detect::windows_display_names)
        .await
        .unwrap_or_default();
    let (outcome, framework) = windows::install_setup_exe(req.file, on_line).await?;
    manifest.setup = Some(framework);
    if outcome.installed() {
        let after = tokio::task::spawn_blocking(crate::detect::windows_display_names)
            .await
            .unwrap_or_default();
        let new: Vec<&String> = after.iter().filter(|n| !before.contains(n)).collect();
        let names = [
            req.app.windows_display_name.clone().unwrap_or_default().to_lowercase(),
            req.app.display_name().to_lowercase(),
        ];
        manifest.windows_display_name = new
            .iter()
            .find(|n| names.iter().any(|x| !x.is_empty() && n.to_lowercase().contains(x)))
            .or(new.first())
            .map(|s| s.to_string())
            .or_else(|| req.app.windows_display_name.clone());
    }
    Ok(outcome)
}

/// Whether a downloaded `.exe` classified as portable is really a setup
/// program (an installer framework is recognised in it).
pub fn exe_is_setup(file: &Path) -> bool {
    #[cfg(windows)]
    {
        windows::sniff_setup(file) != crate::installed::SetupFramework::Unknown
    }
    #[cfg(not(windows))]
    {
        let mut buf = Vec::new();
        if let Ok(f) = std::fs::File::open(file) {
            use std::io::Read;
            let _ = f.take(16 * 1024 * 1024).read_to_end(&mut buf);
        }
        crate::installed::SetupFramework::sniff(&buf) != crate::installed::SetupFramework::Unknown
    }
}

/// Uninstalls `app`: through its install manifest when there is one, else
/// through the OS package manager (Linux needs the app's Debian package name;
/// Windows looks up the MSI product code of the matching
/// "Programs and Features" entry). The manifest is deleted on success.
pub async fn uninstall(
    app: &TrackedApp,
    opts: Options<'_>,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    let manifest = Manifest::load(opts.manifests, app.id);
    let manifests = opts.manifests.to_path_buf();
    let outcome = match &manifest {
        Some(m) if m.root.is_some() => {
            let dirs = UserDirs::detect()?;
            let mut on_line = on_line;
            userspace::uninstall(m, &dirs, &mut on_line)?;
            Outcome::Uninstalled
        }
        #[cfg(target_os = "linux")]
        Some(m) if m.kind == AssetKind::Snap => {
            let name = m.package.as_deref().ok_or_else(|| {
                Error::Installer("the snap name of this install is unknown".into())
            })?;
            linux::uninstall_snap(name, on_line).await?
        }
        #[cfg(target_os = "linux")]
        Some(m) if m.kind == AssetKind::Flatpak => {
            let id = m.package.as_deref().ok_or_else(|| {
                Error::Installer("the Flatpak id of this install is unknown".into())
            })?;
            linux::uninstall_flatpak(id, on_line).await?
        }
        #[cfg(windows)]
        Some(m) if m.kind == AssetKind::Msix => {
            let name = m.package.as_deref().ok_or_else(|| {
                Error::Installer("the MSIX package name of this install is unknown".into())
            })?;
            windows::uninstall_msix(name, on_line).await?
        }
        #[cfg(windows)]
        Some(m) if m.kind == AssetKind::SetupExe => {
            let name = m
                .windows_display_name
                .clone()
                .unwrap_or_else(|| crate::detect::windows_entry_name(app));
            let entry = tokio::task::spawn_blocking(move || crate::detect::uninstall_commands(&name))
                .await
                .map_err(|e| Error::Installer(e.to_string()))?
                .ok_or_else(|| {
                    Error::Installer(
                        "no uninstaller is registered for this app; it may already be removed".into(),
                    )
                })?;
            windows::uninstall_registered(
                entry.0,
                entry.1,
                m.setup.unwrap_or(crate::installed::SetupFramework::Unknown),
                opts,
                on_line,
            )
            .await?
        }
        _ => package_manager_uninstall(app, manifest.as_ref(), opts, on_line).await?,
    };
    if outcome.uninstalled() {
        Manifest::remove(&manifests, app.id)?;
    }
    Ok(outcome)
}

async fn package_manager_uninstall(
    app: &TrackedApp,
    manifest: Option<&Manifest>,
    opts: Options<'_>,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    #[cfg(target_os = "linux")]
    {
        let _ = &opts;
        let pkg = manifest
            .and_then(|m| m.package.as_deref())
            .or(app.package_name.as_deref())
            .ok_or_else(|| {
                crate::Error::Installer(
                    "the Debian package name is unknown; set it in the app's settings".into(),
                )
            })?;
        linux::uninstall_deb(pkg, on_line).await
    }
    #[cfg(windows)]
    {
        let _ = manifest;
        let name = crate::detect::windows_entry_name(app);
        let code = tokio::task::spawn_blocking({
            let name = name.clone();
            move || crate::detect::msi_product_code(&name)
        })
        .await
        .map_err(|e| crate::Error::Installer(e.to_string()))?;
        match code {
            Some(code) => windows::uninstall_msi(&code, opts, on_line).await,
            None => {
                // Installed by a setup program outside this application.
                let entry = tokio::task::spawn_blocking(move || crate::detect::uninstall_commands(&name))
                    .await
                    .map_err(|e| crate::Error::Installer(e.to_string()))?
                    .ok_or_else(|| {
                        crate::Error::Installer(format!(
                            "no installation matching '{}' was found; uninstall it from Settings > Apps instead",
                            crate::detect::windows_entry_name(app)
                        ))
                    })?;
                windows::uninstall_registered(
                    entry.0,
                    entry.1,
                    crate::installed::SetupFramework::Unknown,
                    opts,
                    on_line,
                )
                .await
            }
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (app, manifest, opts, on_line);
        Err(crate::Error::Installer("unsupported platform".into()))
    }
}

/// Whether a snap / Flatpak / MSIX package recorded in a manifest is still installed.
pub async fn package_present(kind: AssetKind, id: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::package_present(kind, id).await
    }
    #[cfg(windows)]
    {
        kind == AssetKind::Msix && windows::msix_present(id).await
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (kind, id);
        false
    }
}

/// Runs a downloaded install script as the current user, non-interactively
/// (stdin is closed), streaming its output to `on_line`. Exit code 0 means
/// installed.
pub async fn run_script(
    file: &Path,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    #[cfg(windows)]
    let (mut cmd, shown) = {
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(file);
        // CREATE_NO_WINDOW: no console window pops up from the tray app.
        cmd.creation_flags(0x0800_0000);
        (cmd, "powershell")
    };
    #[cfg(not(windows))]
    let (mut cmd, shown) = {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(file);
        (cmd, "sh")
    };
    if let Some(dir) = file.parent() {
        cmd.current_dir(dir);
    }
    on_line(format!("$ {shown} {}", file.display()));
    let (code, tail) = run_streaming(cmd, shown, on_line).await?;
    Ok(match code {
        Some(0) => Outcome::Installed,
        code => Outcome::Failed {
            code,
            message: tail
                .last()
                .cloned()
                .unwrap_or_else(|| format!("install script failed with exit code {code:?}")),
        },
    })
}

/// Spawns `cmd` with stdin closed, forwards stdout and stderr lines to
/// `on_line`, and returns the exit code with the last 20 lines.
pub(crate) async fn run_streaming(
    mut cmd: Command,
    name: &str,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<(Option<i32>, Vec<String>)> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error::Installer(format!("failed to start {name}: {e}")))?;

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    for reader in [
        Box::new(stdout) as Box<dyn tokio::io::AsyncRead + Unpin + Send>,
        Box::new(stderr),
    ] {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let _ = tx.send(line);
            }
        });
    }
    drop(tx);
    let mut tail: Vec<String> = Vec::new();
    while let Some(line) = rx.recv().await {
        tail.push(line.clone());
        if tail.len() > 20 {
            tail.remove(0);
        }
        on_line(line);
    }
    let status = child.wait().await?;
    Ok((status.code(), tail))
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`.
pub fn is_product_code(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    let groups: Vec<&str> = inner.split('-').collect();
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|g| g.chars().all(|c| c.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_code_shape() {
        assert!(is_product_code("{0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9}"));
        assert!(!is_product_code("0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9"));
        assert!(!is_product_code("{0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F}"));
        assert!(!is_product_code("{0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8FG}"));
        assert!(!is_product_code("{x\" /qn REMOVE=ALL}"));
        assert!(!is_product_code("MyApp"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_script_and_maps_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("ok.sh");
        std::fs::write(&ok, "echo installing\necho done >&2\n").unwrap();
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let l = lines.clone();
        let out = run_script(&ok, move |line| l.lock().unwrap().push(line))
            .await
            .unwrap();
        assert_eq!(out, Outcome::Installed);
        let lines = lines.lock().unwrap().clone();
        assert!(lines.contains(&"installing".to_string()));
        assert!(lines.contains(&"done".to_string()));

        let bad = dir.path().join("bad.sh");
        std::fs::write(&bad, "echo 'curl: (22) 404'\nexit 3\n").unwrap();
        match run_script(&bad, |_| {}).await.unwrap() {
            Outcome::Failed { code, message } => {
                assert_eq!(code, Some(3));
                assert_eq!(message, "curl: (22) 404");
            }
            other => panic!("{other:?}"),
        }
    }
}
