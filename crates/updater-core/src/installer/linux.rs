use super::{which, Outcome};
use crate::{Error, Result};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tokio::process::Command;

/// apt's unprivileged `_apt` user must be able to read the file, and root
/// should not install from a path the user can still modify. Copy the package
/// into a fresh directory under /tmp, readable but not writable by others.
fn stage(file: &Path) -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    let dir = tempfile::Builder::new()
        .prefix("gh-release-updater-")
        .tempdir_in("/tmp")?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755))?;
    let name = file
        .file_name()
        .ok_or_else(|| Error::Installer("bad file name".into()))?;
    let staged = dir.path().join(name);
    std::fs::copy(file, &staged)?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o644))?;
    Ok((dir, staged))
}

pub async fn install_deb(
    file: &Path,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    let (_guard, staged) = stage(file)?;
    run_apt("install", staged.as_os_str(), Outcome::Installed, on_line).await
}

/// Package names (Debian, snap) start with an alphanumeric character, so a
/// valid name can never be read as an option.
fn check_package_name(package: &str, what: &str) -> Result<()> {
    if !package.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '_'))
    {
        return Err(Error::Installer(format!("invalid {what} name '{package}'")));
    }
    Ok(())
}

/// `pkexec apt-get remove -y <package>`: removes the package, keeps its
/// system-wide configuration files (like `apt remove`).
pub async fn uninstall_deb(
    package: &str,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    check_package_name(package, "Debian package")?;
    run_apt("remove", package.as_ref(), Outcome::Uninstalled, on_line).await
}

/// Runs `pkexec env DEBIAN_FRONTEND=noninteractive apt-get <action> -y <target>`,
/// streaming its output to `on_line`. Exit code 0 maps to `success`.
async fn run_apt(
    action: &str,
    target: &std::ffi::OsStr,
    success: Outcome,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    let mut args: Vec<OsString> = vec![
        "/usr/bin/env".into(),
        "DEBIAN_FRONTEND=noninteractive".into(),
        "/usr/bin/apt-get".into(),
    ];
    args.extend(
        [action, "-y", "-o", "Dpkg::Use-Pty=0", "-o", "APT::Color=0"]
            .iter()
            .map(OsString::from),
    );
    args.push(target.into());
    let shown = format!("apt-get {action} -y {}", target.to_string_lossy());
    let (outcome, _) = run_pkexec(&args, &shown, success, on_line).await?;
    Ok(match outcome {
        Outcome::Failed { code, message } if message.is_empty() => Outcome::Failed {
            code,
            message: "apt-get failed".into(),
        },
        o => o,
    })
}

/// Runs a command as root through pkexec (polkit password dialog). Returns
/// the outcome and the last output lines.
async fn run_pkexec(
    args: &[OsString],
    shown: &str,
    success: Outcome,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<(Outcome, Vec<String>)> {
    let pkexec = which("pkexec").ok_or_else(|| {
        Error::Installer("pkexec not found: install the 'pkexec' (polkit) package".into())
    })?;
    on_line(format!("$ pkexec {shown}"));
    let mut cmd = Command::new(pkexec);
    cmd.args(args);
    let (code, tail) = super::run_streaming(cmd, "pkexec", on_line).await?;
    let outcome = match code {
        Some(0) => success,
        // pkexec: 126 = authorization dismissed/denied, 127 = auth failed or no agent.
        Some(126) => Outcome::Cancelled,
        Some(127) => Outcome::Failed {
            code: Some(127),
            message: "Authentication failed or no polkit agent is running".into(),
        },
        code => Outcome::Failed {
            code,
            message: tail
                .iter()
                .rev()
                .find(|l| {
                    let l = l.to_ascii_lowercase();
                    l.starts_with("e:") || l.contains("error")
                })
                .or(tail.last())
                .cloned()
                .unwrap_or_default(),
        },
    };
    Ok((outcome, tail))
}

/// `name:` and `confinement:` of a snap file, read with `unsquashfs` when
/// available (snapd depends on squashfs-tools).
async fn snap_meta(file: &Path) -> (Option<String>, bool) {
    let Some(unsquashfs) = which("unsquashfs") else {
        return (None, false);
    };
    let Ok(out) = Command::new(unsquashfs)
        .arg("-cat")
        .arg(file)
        .arg("meta/snap.yaml")
        .output()
        .await
    else {
        return (None, false);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .map(|v| v.trim().trim_matches(['"', '\'']).to_string())
    };
    let classic = field("confinement:").is_some_and(|c| c == "classic");
    (field("name:"), classic)
}

/// `pkexec snap install --dangerous <file>`. Returns the snap name.
pub async fn install_snap(
    file: &Path,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<(Outcome, Option<String>)> {
    which("snap").ok_or_else(|| {
        Error::Installer("snap is not installed: sudo apt install snapd".into())
    })?;
    let (_guard, staged) = stage(file)?;
    let (name, classic) = snap_meta(&staged).await;
    on_line(
        "Installing a snap file that is not from the Snap Store: it gets no automatic \
         Snap Store updates (this application updates it instead)."
            .into(),
    );
    let mut args: Vec<OsString> = vec!["/usr/bin/snap".into(), "install".into(), "--dangerous".into()];
    if classic {
        args.push("--classic".into());
    }
    args.push(staged.clone().into());
    let shown = format!(
        "snap install --dangerous{} {}",
        if classic { " --classic" } else { "" },
        staged.display()
    );
    let (outcome, tail) = run_pkexec(&args, &shown, Outcome::Installed, on_line).await?;
    // "<name> <version> installed"
    let name = name.or_else(|| {
        tail.iter()
            .find(|l| l.trim_end().ends_with(" installed"))
            .and_then(|l| l.split_whitespace().next())
            .map(str::to_string)
    });
    if let Some(n) = &name {
        check_package_name(n, "snap")?;
    }
    Ok((outcome, name))
}

pub async fn uninstall_snap(
    name: &str,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    check_package_name(name, "snap")?;
    let args: Vec<OsString> = vec!["/usr/bin/snap".into(), "remove".into(), name.into()];
    Ok(run_pkexec(&args, &format!("snap remove {name}"), Outcome::Uninstalled, on_line)
        .await?
        .0)
}

/// Installed user Flatpak applications.
async fn flatpak_apps(flatpak: &Path) -> Vec<String> {
    Command::new(flatpak)
        .args(["list", "--user", "--app", "--columns=application"])
        .output()
        .await
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn check_flatpak_id(id: &str) -> Result<()> {
    if id.starts_with('-')
        || id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(Error::Installer(format!("invalid Flatpak application id '{id}'")));
    }
    Ok(())
}

/// `flatpak install --user` of a bundle (`.flatpak`) or a reference file
/// (`.flatpakref`). No elevation. Returns the application id when known.
pub async fn install_flatpak(
    file: &Path,
    previous_id: Option<&str>,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<(Outcome, Option<String>)> {
    let flatpak = which("flatpak").ok_or_else(|| {
        Error::Installer("flatpak is not installed: sudo apt install flatpak".into())
    })?;
    let before = flatpak_apps(&flatpak).await;
    let is_ref = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("flatpakref"));
    let mut ref_name = None;
    if is_ref {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        ref_name = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("Name="))
            .map(|s| s.trim().to_string());
    }
    let mut cmd = Command::new(&flatpak);
    cmd.args(["install", "--user", "-y", "--noninteractive"])
        .arg(if is_ref { "--from" } else { "--bundle" })
        .arg(file);
    on_line(format!(
        "$ flatpak install --user -y --noninteractive {} {}",
        if is_ref { "--from" } else { "--bundle" },
        file.display()
    ));
    let (code, tail) = super::run_streaming(cmd, "flatpak", on_line).await?;
    let outcome = match code {
        Some(0) => Outcome::Installed,
        code => Outcome::Failed {
            code,
            message: tail
                .iter()
                .rev()
                .find(|l| l.to_ascii_lowercase().contains("error"))
                .or(tail.last())
                .cloned()
                .unwrap_or_else(|| "flatpak install failed".into()),
        },
    };
    let after = flatpak_apps(&flatpak).await;
    let id = after
        .into_iter()
        .find(|a| !before.contains(a))
        .or(ref_name)
        .or(previous_id.map(str::to_string));
    if let Some(id) = &id {
        check_flatpak_id(id)?;
    }
    Ok((outcome, id))
}

pub async fn uninstall_flatpak(
    id: &str,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    check_flatpak_id(id)?;
    let flatpak = which("flatpak")
        .ok_or_else(|| Error::Installer("flatpak is not installed".into()))?;
    on_line(format!("$ flatpak uninstall --user -y --noninteractive {id}"));
    let mut cmd = Command::new(flatpak);
    cmd.args(["uninstall", "--user", "-y", "--noninteractive", id]);
    let (code, tail) = super::run_streaming(cmd, "flatpak", on_line).await?;
    Ok(match code {
        Some(0) => Outcome::Uninstalled,
        code => Outcome::Failed {
            code,
            message: tail.last().cloned().unwrap_or_else(|| "flatpak uninstall failed".into()),
        },
    })
}

/// Whether a snap / flatpak package recorded in a manifest is still installed.
pub async fn package_present(kind: crate::assets::AssetKind, id: &str) -> bool {
    use crate::assets::AssetKind;
    let (prog, args): (&str, Vec<&str>) = match kind {
        AssetKind::Snap => ("snap", vec!["list", id]),
        AssetKind::Flatpak => ("flatpak", vec!["info", "--user", id]),
        _ => return false,
    };
    let Some(p) = which(prog) else { return false };
    Command::new(p)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}
