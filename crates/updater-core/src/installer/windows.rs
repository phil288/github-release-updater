use super::{is_product_code, Options, Outcome};
use crate::config::MsiUi;
use crate::installed::SetupFramework;
use crate::{Error, Result};
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;
const ERROR_SUCCESS_REBOOT_INITIATED: u32 = 1641;
const ERROR_INSTALL_USEREXIT: u32 = 1602;

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Starts `file` with `params` through ShellExecuteEx and waits for it.
/// With `elevate`, the `runas` verb forces a UAC prompt; otherwise Windows
/// still prompts when the program's manifest requires administrator rights.
/// Returns the exit code, or `None` when the user declined the UAC prompt.
fn shell_execute(file: &Path, params: &str, elevate: bool) -> std::result::Result<Option<u32>, String> {
    let verb = wide("runas".as_ref());
    let file_w = wide(file.as_os_str());
    let params = wide(params.as_ref());
    let dir = file.parent().map(|d| wide(d.as_os_str()));
    // SAFETY: all pointers reference live, NUL-terminated buffers for the
    // duration of the call; the struct is zero-initialised as the API expects.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = if elevate { verb.as_ptr() } else { std::ptr::null() };
        info.lpFile = file_w.as_ptr();
        info.lpParameters = params.as_ptr();
        if let Some(d) = &dir {
            info.lpDirectory = d.as_ptr();
        }
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            let err = GetLastError();
            return if err == ERROR_CANCELLED {
                Ok(None)
            } else {
                Err(format!("could not start {}: error {err}", file.display()))
            };
        }
        if info.hProcess.is_null() {
            return Err(format!("{} did not start", file.display()));
        }
        let wait = WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let ok = GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if wait != WAIT_OBJECT_0 || ok == 0 {
            return Err(format!("failed to wait for {}", file.display()));
        }
        Ok(Some(code))
    }
}

async fn run(file: PathBuf, params: String, elevate: bool) -> Result<Option<u32>> {
    tokio::task::spawn_blocking(move || shell_execute(&file, &params, elevate))
        .await
        .map_err(|e| Error::Installer(e.to_string()))?
        .map_err(Error::Installer)
}

fn system32(exe: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(root).join("System32").join(exe)
}

pub async fn install_msi(
    file: &Path,
    opts: Options<'_>,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("install");
    // File names were sanitised on download, so quoting is sufficient.
    let action = format!("/i \"{}\"", file.display());
    run_msiexec(
        &action,
        stem,
        opts,
        Outcome::Installed,
        Outcome::InstalledRebootRequired,
        on_line,
    )
    .await
}

/// `msiexec /x {PRODUCT-CODE}`. `product_code` must be a braced GUID.
pub async fn uninstall_msi(
    product_code: &str,
    opts: Options<'_>,
    on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    if !is_product_code(product_code) {
        return Err(Error::Installer(format!(
            "invalid MSI product code '{product_code}'"
        )));
    }
    let action = format!("/x {product_code}");
    run_msiexec(
        &action,
        "uninstall",
        opts,
        Outcome::Uninstalled,
        Outcome::UninstalledRebootRequired,
        on_line,
    )
    .await
}

async fn run_msiexec(
    action: &str,
    log_stem: &str,
    opts: Options<'_>,
    success: Outcome,
    success_reboot: Outcome,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    std::fs::create_dir_all(opts.log_dir)?;
    let log: PathBuf = opts.log_dir.join(format!(
        "{log_stem}-{}.log",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    ));
    let ui = match opts.msi_ui {
        MsiUi::Passive => "/passive",
        MsiUi::Full => "",
    };
    let params = format!("{action} {ui} /norestart /l*v \"{}\"", log.display());
    on_line(format!("> msiexec {params}"));
    on_line("Waiting for administrator approval (UAC)…".into());

    let code = run(system32("msiexec.exe"), params, true).await?;
    on_line(format!("Installer log: {}", log.display()));
    Ok(match code {
        None => Outcome::Cancelled,
        Some(0) => success,
        Some(ERROR_SUCCESS_REBOOT_REQUIRED | ERROR_SUCCESS_REBOOT_INITIATED) => success_reboot,
        Some(ERROR_INSTALL_USEREXIT) => Outcome::Cancelled,
        Some(c) => Outcome::Failed {
            code: Some(c as i32),
            message: format!("msiexec exited with code {c}; see {}", log.display()),
        },
    })
}

/// Identifies the installer framework of a setup program from its first
/// megabytes (where NSIS, Inno Setup, Burn and Squirrel leave their markers).
pub fn sniff_setup(file: &Path) -> SetupFramework {
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(file) {
        let _ = f.take(16 * 1024 * 1024).read_to_end(&mut buf);
    }
    SetupFramework::sniff(&buf)
}

fn map_setup_exit(code: Option<u32>, framework: SetupFramework, success: Outcome, reboot: Outcome) -> Outcome {
    match code {
        None => Outcome::Cancelled,
        Some(0) => success,
        Some(ERROR_SUCCESS_REBOOT_REQUIRED | ERROR_SUCCESS_REBOOT_INITIATED) => reboot,
        Some(ERROR_INSTALL_USEREXIT) => Outcome::Cancelled,
        // Inno Setup: 2 = cancelled by the user before installation, 5 = cancelled during.
        Some(2 | 5) if framework == SetupFramework::Inno => Outcome::Cancelled,
        // NSIS: 1 = cancelled by the user.
        Some(1) if framework == SetupFramework::Nsis => Outcome::Cancelled,
        Some(c) => Outcome::Failed {
            code: Some(c as i32),
            message: format!("the setup program exited with code {c}"),
        },
    }
}

/// Runs a setup program unattended when its framework is known, otherwise
/// with its own wizard. Windows asks for administrator rights only if the
/// program requires them.
pub async fn install_setup_exe(
    file: &Path,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<(Outcome, SetupFramework)> {
    let framework = {
        let f = file.to_path_buf();
        tokio::task::spawn_blocking(move || sniff_setup(&f))
            .await
            .map_err(|e| Error::Installer(e.to_string()))?
    };
    let args = framework.silent_install_args().join(" ");
    match framework {
        SetupFramework::Unknown => on_line(
            "Unknown setup program: its installer window opens; follow it to finish.".into(),
        ),
        f => on_line(format!("{f:?} setup program: installing silently.")),
    }
    on_line(format!("> {} {args}", file.display()));
    let code = run(file.to_path_buf(), args, false).await?;
    Ok((
        map_setup_exit(code, framework, Outcome::Installed, Outcome::InstalledRebootRequired),
        framework,
    ))
}

/// Splits an `UninstallString` into program and arguments.
pub fn split_command_line(s: &str) -> Option<(PathBuf, String)> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('"') {
        let (prog, args) = rest.split_once('"')?;
        return Some((PathBuf::from(prog), args.trim().to_string()));
    }
    // Unquoted: the program ends at ".exe".
    let lower = s.to_ascii_lowercase();
    let end = lower.find(".exe").map(|i| i + 4).unwrap_or(s.len());
    Some((PathBuf::from(&s[..end]), s[end..].trim().to_string()))
}

/// Runs the uninstaller registered for a setup-program install.
pub async fn uninstall_registered(
    quiet: Option<String>,
    normal: Option<String>,
    framework: SetupFramework,
    opts: Options<'_>,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    let (cmdline, add_silent) = match (quiet, normal) {
        (Some(q), _) => (q, false),
        (None, Some(n)) => (n, true),
        (None, None) => {
            return Err(Error::Installer(
                "no uninstaller is registered for this app; remove it from Settings > Apps".into(),
            ))
        }
    };
    let (prog, mut args) = split_command_line(&cmdline)
        .ok_or_else(|| Error::Installer(format!("cannot parse uninstall command: {cmdline}")))?;
    // MSI-based entries: go through msiexec with a validated product code.
    if prog
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("msiexec.exe"))
    {
        let code = args
            .split(|c: char| c.is_whitespace() || c == '/')
            .filter_map(|t| t.strip_prefix(['X', 'x', 'I', 'i']).or(Some(t)))
            .find(|t| is_product_code(t))
            .map(str::to_string)
            .ok_or_else(|| Error::Installer(format!("unexpected uninstall command: {cmdline}")))?;
        return uninstall_msi(&code, opts, on_line).await;
    }
    if add_silent {
        for a in framework.silent_uninstall_args() {
            if !args.contains(a) {
                args.push(' ');
                args.push_str(a);
            }
        }
    }
    on_line(format!("> {} {args}", prog.display()));
    let code = run(prog, args.trim().to_string(), false).await?;
    Ok(map_setup_exit(code, framework, Outcome::Uninstalled, Outcome::UninstalledRebootRequired))
}

/// Identity name declared in an MSIX / AppX package or bundle.
pub fn msix_identity(file: &Path) -> Option<String> {
    let f = std::fs::File::open(file).ok()?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(f)).ok()?;
    let mut text = String::new();
    for name in ["AppxManifest.xml", "AppxMetadata/AppxBundleManifest.xml"] {
        if let Ok(mut e) = zip.by_name(name) {
            e.read_to_string(&mut text).ok()?;
            break;
        }
    }
    let i = text.find("<Identity")?;
    let tag = &text[i..i + text[i..].find('>')?];
    let n = tag.find(" Name=\"")? + 7;
    let name = &tag[n..n + tag[n..].find('"')?];
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .then(|| name.to_string())
}

async fn powershell(script: String, on_line: impl FnMut(String) + Send + 'static) -> Result<(Option<i32>, Vec<String>)> {
    let cmd: tokio::process::Command = super::powershell_command(&script).into();
    super::run_streaming(cmd, "powershell", on_line).await
}

/// `Add-AppxPackage` for the current user. Returns the package name.
pub async fn install_msix(
    file: &Path,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<(Outcome, Option<String>)> {
    let name = msix_identity(file);
    let script = format!(
        "$ErrorActionPreference='Stop'; Add-AppxPackage -Path {} -ForceApplicationShutdown",
        super::userspace::windows_env::ps_quote(&file.to_string_lossy())
    );
    on_line(format!("> Add-AppxPackage -Path {}", file.display()));
    let (code, tail) = powershell(script, on_line).await?;
    Ok((
        match code {
            Some(0) => Outcome::Installed,
            code => Outcome::Failed {
                code,
                message: tail.last().cloned().unwrap_or_else(|| "Add-AppxPackage failed".into()),
            },
        },
        name,
    ))
}

pub async fn uninstall_msix(
    name: &str,
    mut on_line: impl FnMut(String) + Send + 'static,
) -> Result<Outcome> {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) {
        return Err(Error::Installer(format!("invalid package name '{name}'")));
    }
    let script = format!(
        "$ErrorActionPreference='Stop'; Get-AppxPackage -Name '{name}' | Remove-AppxPackage"
    );
    on_line(format!("> Get-AppxPackage -Name {name} | Remove-AppxPackage"));
    let (code, tail) = powershell(script, on_line).await?;
    Ok(match code {
        Some(0) => Outcome::Uninstalled,
        code => Outcome::Failed {
            code,
            message: tail.last().cloned().unwrap_or_else(|| "Remove-AppxPackage failed".into()),
        },
    })
}

/// Whether an MSIX package is installed for the current user.
pub async fn msix_present(name: &str) -> bool {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) {
        return false;
    }
    let script = format!("if (Get-AppxPackage -Name '{name}') {{ exit 0 }} else {{ exit 1 }}");
    let mut cmd: tokio::process::Command = super::powershell_command(&script).into();
    cmd.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}
