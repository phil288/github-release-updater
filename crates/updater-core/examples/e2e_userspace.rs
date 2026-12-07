//! End-to-end check of the user-space install path against real releases,
//! inside a throw-away HOME (nothing outside it is touched):
//!
//!     cargo run -p updater-core --example e2e_userspace -- owner/name [--source]
//!
//! Picks the best user-space asset (AppImage, archive, bare executable) of the
//! latest release, downloads, verifies and installs it, lists what was
//! created, then uninstalls and checks that everything is gone. With
//! `--source`, builds the repository from source instead (runs its build!).

use std::path::Path;
use updater_core::assets::{self, Platform};
use updater_core::check::{self, UpdateInfo};
use updater_core::config::{Settings, TrackedApp};
use updater_core::installer::{self, UserDirs};
use updater_core::{github, installed::Manifest, source};

fn tree(dir: &Path, depth: usize) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let link = std::fs::read_link(&p).map(|t| format!(" -> {}", t.display())).unwrap_or_default();
        println!("{}{}{link}", "  ".repeat(depth), e.file_name().to_string_lossy());
        if p.is_dir() && !p.is_symlink() && depth < 2 {
            tree(&p, depth + 1);
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repo = args.first().ok_or("usage: e2e_userspace <owner/name> [--source]")?;
    let home = tempfile::tempdir()?;
    // SAFETY: single-threaded at this point; only this example reads them.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::remove_var("XDG_DATA_HOME");
    }
    let client = github::Client::new(std::env::var("GITHUB_TOKEN").ok())?;
    let app = TrackedApp::new(repo)?;
    let platform = Platform::current();
    let dirs = UserDirs::detect()?;
    let manifests = home.path().join("manifests");
    let logs = home.path().join("logs");
    let opts = installer::Options {
        msi_ui: Default::default(),
        log_dir: &logs,
        manifests: &manifests,
    };
    let progress = |p: check::Progress| {
        if let check::Progress::Log { line } = p {
            println!("  | {line}");
        }
    };

    let report = if args.iter().any(|a| a == "--source") {
        let preview = check::preview(&client, &app, platform).await?.ok_or("nothing to build")?;
        let src = preview.source.ok_or("no buildable source detected")?;
        let plan = source::prepare(&app, &src, &home.path().join("cache"), &dirs, |l| println!("  | {l}")).await?;
        println!("plan: {}\n  {}", plan.system_label, plan.commands.join("\n  "));
        if !plan.blockers.is_empty() {
            return Err(format!("blocked: {:?}", plan.blockers).into());
        }
        check::build_from_source(&plan, &app, opts, progress).await?
    } else {
        let releases = client.releases(&app.repo).await?;
        let release = github::pick_highest(&releases, false).ok_or("no release")?;
        let sel = assets::select_with(&release.assets, platform, None, |k| {
            k.user_space() && installer::kind_usable(k) && k != assets::AssetKind::Flatpak
        })
        .ok_or("no user-space asset")?;
        println!("{}: {} ({:?})", release.tag_name, sel.asset.name, sel.kind);
        let update = UpdateInfo {
            app_id: app.id,
            app_name: app.display_name().into(),
            repo: app.repo.clone(),
            installed_version: None,
            tag: release.tag_name.clone(),
            release_name: None,
            html_url: release.html_url.clone(),
            published_at: None,
            notes: None,
            prerelease: false,
            asset: Some(sel.asset.clone()),
            asset_kind: Some(sel.kind),
            install_script: None,
            source: None,
            release_assets: release.assets.clone(),
            intermediate_tags: vec![],
        };
        check::download_and_install(
            &client,
            &update,
            &app,
            &Settings::default(),
            &home.path().join("cache"),
            opts,
            progress,
        )
        .await?
    };
    println!("outcome: {:?}, verified: {}, commands: {:?}", report.outcome, report.verified, report.commands);
    if !report.outcome.installed() {
        return Err("not installed".into());
    }
    println!("--- created in HOME:");
    tree(&home.path().join(".local"), 0);
    let manifest = Manifest::load(&manifests, app.id).ok_or("no manifest")?;
    let detected = updater_core::detect::installed_version(&app, Some(&manifests)).await;
    println!("detected version: {detected:?}");
    for c in &manifest.commands {
        let out = std::process::Command::new(dirs.bin.join(c)).arg("--version").output();
        match out {
            Ok(o) => println!(
                "$ {c} --version -> {}",
                String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim()
            ),
            Err(e) => println!("$ {c} --version -> {e}"),
        }
    }
    let outcome = installer::uninstall(&app, opts, |l| println!("  | {l}")).await?;
    println!("uninstall: {outcome:?}");
    let leftovers: Vec<_> = manifest.files.iter().filter(|f| std::fs::symlink_metadata(f).is_ok()).collect();
    let root_left = manifest.root.as_ref().is_some_and(|r| r.exists());
    println!("leftovers: {leftovers:?}, root left: {root_left}, manifest left: {}", Manifest::load(&manifests, app.id).is_some());
    if !leftovers.is_empty() || root_left {
        return Err("uninstall left files behind".into());
    }
    println!("OK");
    Ok(())
}
