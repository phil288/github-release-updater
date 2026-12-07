//! Update check and install pipeline shared by the scheduler and the UI.

use crate::assets::{self, Asset, AssetKind, Platform};
use crate::checksum::{self, Source};
use crate::config::{Settings, TrackedApp};
use crate::github::{self, Client, Release};
use crate::installer::{self, Outcome};
use crate::source::{BuildSystem, SourceRef};
use crate::{download, version, Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// An update that can be installed on this machine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateInfo {
    pub app_id: Uuid,
    pub app_name: String,
    pub repo: String,
    pub installed_version: Option<String>,
    pub tag: String,
    pub release_name: Option<String>,
    pub html_url: String,
    pub published_at: Option<String>,
    pub notes: Option<String>,
    pub prerelease: bool,
    /// Release asset to install; `None` when installed by [`Self::install_script`]
    /// or built from [`Self::source`].
    #[serde(default)]
    pub asset: Option<Asset>,
    /// Format of [`Self::asset`].
    #[serde(default)]
    pub asset_kind: Option<AssetKind>,
    /// URL of the install script run instead of installing an asset.
    #[serde(default)]
    pub install_script: Option<String>,
    /// Source revision to build when no release asset fits this machine.
    /// Always needs the user's confirmation of a build plan.
    #[serde(default)]
    pub source: Option<SourceRef>,
    /// Every asset of the release; needed to locate checksum files.
    pub release_assets: Vec<Asset>,
    /// Releases between the installed version and `tag` that are jumped over
    /// (newest first). Updates always go straight to the highest version.
    #[serde(default)]
    pub intermediate_tags: Vec<String>,
}

impl UpdateInfo {
    /// Installs without a password / UAC prompt.
    pub fn needs_confirmation(&self) -> bool {
        self.source.is_some()
    }
}

/// Result of looking at one tracked app.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CheckResult {
    UpToDate { tag: String },
    Skipped { tag: String },
    Available(Box<UpdateInfo>),
    /// No release, no tag with a build system we can use.
    NoRelease,
    /// The release has nothing installable here and the source cannot be built.
    NoMatchingAsset { tag: String, assets: Vec<String> },
    Error { message: String },
}

/// Preview shown while editing an app: what would be installed.
#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub tag: String,
    pub selected: Option<String>,
    pub selected_kind: Option<AssetKind>,
    /// Installs into the user's home, no password / UAC prompt.
    pub user_space: bool,
    pub installer_assets: Vec<String>,
    pub checksum: Option<String>,
    /// Install script used instead of an asset on this OS.
    pub install_script: Option<String>,
    /// Built from source (after confirmation) because no asset fits.
    pub source: Option<SourceRef>,
}

/// Fetches the releases, with a second page when the first 50 hold no
/// eligible release (projects publishing many nightlies).
async fn fetch_releases(client: &Client, app: &TrackedApp) -> Result<Vec<Release>> {
    let mut releases = client.releases(&app.repo).await?;
    if releases.len() >= 50 && github::pick_highest(&releases, app.include_prerelease).is_none() {
        releases.extend(client.releases_page(&app.repo, 2).await?);
    }
    Ok(releases)
}

pub async fn preview(
    client: &Client,
    app: &TrackedApp,
    platform: Platform,
) -> Result<Option<Preview>> {
    let pattern = app.compiled_pattern(platform.os)?;
    let releases = fetch_releases(client, app).await?;
    let release = github::pick_highest(&releases, app.include_prerelease);
    let selected = release.and_then(|r| {
        assets::select_with(&r.assets, platform, pattern.as_ref(), installer::kind_usable)
    });
    let install_script = app.install_script(platform.os).map(str::to_string);
    let source = if selected.is_none() && install_script.is_none() {
        find_source(client, app, release, platform).await?
    } else {
        None
    };
    let Some(tag) = release
        .map(|r| r.tag_name.clone())
        .or_else(|| source.as_ref().map(|s| s.label.clone()))
    else {
        return Ok(None);
    };
    let checksum = selected
        .and_then(|s| checksum::find_source(s.asset, &release?.assets))
        .map(|s| match s {
            Source::Digest(_) => "GitHub asset digest".to_string(),
            Source::File(f) => f.name.clone(),
        });
    Ok(Some(Preview {
        tag,
        selected: selected.map(|s| s.asset.name.clone()),
        selected_kind: selected.map(|s| s.kind),
        user_space: selected.is_some_and(|s| s.kind.user_space()),
        installer_assets: release
            .map(|r| assets::candidates(&r.assets, platform))
            .unwrap_or_default(),
        checksum,
        install_script,
        source,
    }))
}

pub async fn check_app(client: &Client, app: &TrackedApp, platform: Platform) -> CheckResult {
    match check_inner(client, app, platform).await {
        Ok(r) => r,
        Err(e) => CheckResult::Error {
            message: e.to_string(),
        },
    }
}

async fn check_inner(client: &Client, app: &TrackedApp, platform: Platform) -> Result<CheckResult> {
    let pattern = app.compiled_pattern(platform.os)?;
    let releases = fetch_releases(client, app).await?;
    let result = evaluate(app, &releases, platform, pattern.as_ref(), installer::kind_usable);
    if matches!(
        result,
        CheckResult::NoRelease | CheckResult::NoMatchingAsset { .. }
    ) {
        let release = github::pick_highest(&releases, app.include_prerelease);
        if let Some(src) = find_source(client, app, release, platform).await? {
            return Ok(evaluate_source(app, src, release));
        }
    }
    Ok(result)
}

/// The source revision to build when nothing else is installable: the
/// highest release's tag, else the highest version tag, else the default
/// branch. `None` when the repository has no build system we can use.
async fn find_source(
    client: &Client,
    app: &TrackedApp,
    release: Option<&Release>,
    platform: Platform,
) -> Result<Option<SourceRef>> {
    let (git_ref, commit, is_tag) = match release {
        Some(r) => (r.tag_name.clone(), None, true),
        None => {
            let tags = client.tags(&app.repo).await?;
            match github::pick_highest_tag(&tags, app.include_prerelease) {
                Some(t) => (t.name.clone(), Some(t.commit.sha.clone()), true),
                None => {
                    let info = client.repo_info(&app.repo).await?;
                    let sha = client.branch_head(&app.repo, &info.default_branch).await?;
                    (info.default_branch, Some(sha), false)
                }
            }
        }
    };
    let names = client
        .root_entries(&app.repo, commit.as_deref().unwrap_or(&git_ref))
        .await?;
    let Some(system) = BuildSystem::detect(&names, platform.os) else {
        return Ok(None);
    };
    let label = if is_tag {
        git_ref.clone()
    } else {
        format!(
            "{git_ref}@{}",
            commit.as_deref().unwrap_or_default().chars().take(7).collect::<String>()
        )
    };
    Ok(Some(SourceRef {
        git_ref,
        commit,
        is_tag,
        label,
        system,
        submodules: names.iter().any(|n| n == ".gitmodules"),
    }))
}

/// Offers a source build of `src` if it is newer than what is installed.
fn evaluate_source(app: &TrackedApp, src: SourceRef, release: Option<&Release>) -> CheckResult {
    let tag = src.label.clone();
    let installed = app.installed_version.as_deref();
    let newer = if src.is_tag {
        version::is_newer(&tag, installed)
    } else {
        installed.is_none_or(|i| i.trim() != tag)
    };
    if !newer {
        return CheckResult::UpToDate { tag };
    }
    if app.skipped_version.as_deref().is_some_and(|s| {
        if src.is_tag {
            !version::compare(&tag, s).is_gt()
        } else {
            s == tag
        }
    }) {
        return CheckResult::Skipped { tag };
    }
    let html_url = release.map(|r| r.html_url.clone()).unwrap_or_else(|| {
        format!(
            "https://github.com/{}/tree/{}",
            app.repo,
            src.commit.as_deref().unwrap_or(&src.git_ref)
        )
    });
    CheckResult::Available(Box::new(UpdateInfo {
        app_id: app.id,
        app_name: app.display_name().to_string(),
        repo: app.repo.clone(),
        installed_version: app.installed_version.clone(),
        tag,
        release_name: release.and_then(|r| r.name.clone()),
        html_url,
        published_at: release.and_then(|r| r.published_at.clone()),
        notes: release.and_then(|r| r.body.as_ref().map(|b| b.chars().take(4000).collect())),
        prerelease: release.is_some_and(|r| r.prerelease),
        asset: None,
        asset_kind: None,
        install_script: None,
        source: Some(src),
        release_assets: release.map(|r| r.assets.clone()).unwrap_or_default(),
        intermediate_tags: Vec::new(),
    }))
}

/// Decides what to offer: only the highest eligible release, never one of the
/// versions in between.
fn evaluate(
    app: &TrackedApp,
    releases: &[Release],
    platform: Platform,
    pattern: Option<&regex::Regex>,
    usable: impl Fn(AssetKind) -> bool,
) -> CheckResult {
    let Some(release) = github::pick_highest(releases, app.include_prerelease) else {
        return CheckResult::NoRelease;
    };
    let release = release.clone();
    let tag = release.tag_name.clone();
    let installed = app.installed_version.as_deref();
    if !version::is_newer(&tag, installed) {
        return CheckResult::UpToDate { tag };
    }
    // Skipping a version also skips everything below it.
    if app
        .skipped_version
        .as_deref()
        .is_some_and(|s| !version::compare(&tag, s).is_gt())
    {
        return CheckResult::Skipped { tag };
    }
    let mut intermediate: Vec<&Release> = releases
        .iter()
        .filter(|r| github::eligible(r, app.include_prerelease))
        .filter(|r| version::is_newer(&r.tag_name, installed))
        .filter(|r| version::compare(&r.tag_name, &tag).is_lt())
        .collect();
    intermediate.sort_by(|a, b| version::compare(&b.tag_name, &a.tag_name));
    let intermediate_tags = intermediate
        .into_iter()
        .map(|r| r.tag_name.clone())
        .collect();
    let install_script = app.install_script(platform.os).map(str::to_string);
    let selected = assets::select_with(&release.assets, platform, pattern, usable)
        .map(|s| (s.asset.clone(), s.kind));
    if selected.is_none() && install_script.is_none() {
        return CheckResult::NoMatchingAsset {
            tag,
            assets: release.assets.iter().map(|a| a.name.clone()).collect(),
        };
    }
    // The script decides what to install; no asset is downloaded.
    let (asset, asset_kind) = match (&install_script, selected) {
        (None, Some((a, k))) => (Some(a), Some(k)),
        _ => (None, None),
    };
    CheckResult::Available(Box::new(UpdateInfo {
        app_id: app.id,
        app_name: app.display_name().to_string(),
        repo: app.repo.clone(),
        installed_version: app.installed_version.clone(),
        tag,
        release_name: release.name,
        html_url: release.html_url,
        published_at: release.published_at,
        notes: release.body.map(|b| b.chars().take(4000).collect()),
        prerelease: release.prerelease,
        asset,
        asset_kind,
        install_script,
        source: None,
        release_assets: release.assets,
        intermediate_tags,
    }))
}

/// Progress reported while installing.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Progress {
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Installing,
    Log { line: String },
}

/// Result of a successful pipeline run (the installer may still have been cancelled).
#[derive(Debug, Clone, Serialize)]
pub struct InstallReport {
    pub outcome: Outcome,
    /// Release that was installed (may be newer than the one the user clicked).
    pub tag: String,
    pub file: PathBuf,
    pub verified: bool,
    /// Debian package name read from the .deb, to fill in `package_name`.
    pub package_name: Option<String>,
    /// "Programs and Features" name created by a setup program.
    #[serde(default)]
    pub windows_display_name: Option<String>,
    pub kind: Option<AssetKind>,
    /// Commands made available (on PATH / in ~/.local/bin).
    #[serde(default)]
    pub commands: Vec<String>,
}

fn report(outcome: Outcome, tag: &str, file: PathBuf, verified: bool, manifest: Option<crate::installed::Manifest>) -> InstallReport {
    InstallReport {
        outcome,
        tag: tag.to_string(),
        file,
        verified,
        package_name: manifest
            .as_ref()
            .filter(|m| m.kind == AssetKind::Deb)
            .and_then(|m| m.package.clone()),
        windows_display_name: manifest.as_ref().and_then(|m| m.windows_display_name.clone()),
        kind: manifest.as_ref().map(|m| m.kind),
        commands: manifest.map(|m| m.commands).unwrap_or_default(),
    }
}

/// Download → verify → install, or download → run for an install script.
/// Source builds go through [`crate::source::prepare`] and [`build_from_source`]
/// instead, because they need the user's confirmation.
pub async fn download_and_install(
    client: &Client,
    update: &UpdateInfo,
    app: &TrackedApp,
    settings: &Settings,
    cache_dir: &Path,
    opts: installer::Options<'_>,
    progress: impl Fn(Progress) + Send + Sync + Clone + 'static,
) -> Result<InstallReport> {
    let repo_dir = update.repo.replace('/', "_");
    let dir = cache_dir
        .join(download::sanitize_file_name(&repo_dir))
        .join(download::sanitize_file_name(&update.tag));
    let asset = match (&update.asset, &update.install_script, &update.source) {
        (_, Some(url), _) => return run_install_script(url, &dir, update, progress).await,
        (Some(asset), None, _) => asset,
        (None, None, Some(_)) => {
            return Err(Error::Installer(
                "this version is built from source and needs your confirmation first".into(),
            ))
        }
        (None, None, None) => {
            return Err(Error::Installer(format!(
                "{} has no installable asset",
                update.tag
            )))
        }
    };
    let dest = dir.join(download::sanitize_file_name(&asset.name));

    // Expected checksum is resolved before the download so a missing one fails fast.
    let expected = match checksum::find_source(asset, &update.release_assets) {
        Some(Source::Digest(h)) => Some(h),
        Some(Source::File(f)) => {
            let text = client.fetch_text(&f.browser_download_url).await?;
            checksum::expected_from_file(&text, &asset.name)
        }
        None => None,
    };
    if expected.is_none() && settings.require_checksum {
        return Err(Error::ChecksumMissing(asset.name.clone()));
    }

    // A verified copy from an earlier attempt (e.g. a cancelled password prompt) is reused.
    let cached = match &expected {
        Some(exp) if dest.is_file() => checksum::hash_file_like(&dest, exp).await.ok().as_ref() == Some(exp),
        _ => false,
    };
    if cached {
        progress(Progress::Log {
            line: format!("Using the already downloaded {}", asset.name),
        });
    } else {
        let http = download::download_client()?;
        let p = progress.clone();
        download::download_verified(&http, &asset.browser_download_url, &dest, asset.size, move |d, t| {
            p(Progress::Downloading {
                downloaded: d,
                total: t,
            })
        })
        .await?;
    }

    progress(Progress::Verifying);
    let verified = match &expected {
        Some(exp) => {
            let actual = checksum::hash_file_like(&dest, exp).await?;
            if *exp != actual {
                let _ = tokio::fs::remove_file(&dest).await;
                return Err(Error::ChecksumMismatch {
                    file: asset.name.clone(),
                    expected: exp.clone(),
                    actual,
                });
            }
            progress(Progress::Log {
                line: format!("{} verified: {actual}", checksum::algorithm_name(exp)),
            });
            true
        }
        None => {
            let actual = checksum::sha256_file(&dest).await?;
            progress(Progress::Log {
                line: format!("No checksum published; SHA-256 is {actual}"),
            });
            false
        }
    };

    let mut kind = update
        .asset_kind
        .or_else(|| assets::classify(&asset.name))
        .ok_or_else(|| Error::Installer(format!("unknown file type: {}", asset.name)))?;
    if kind == AssetKind::PortableExe && installer::exe_is_setup(&dest) {
        kind = AssetKind::SetupExe;
    }
    progress(Progress::Log {
        line: format!(
            "Installing {} ({}{})",
            asset.name,
            kind.label(),
            if kind.user_space() { ", into your home folder" } else { "" }
        ),
    });
    progress(Progress::Installing);
    let p = progress.clone();
    let (outcome, manifest) = installer::install(
        installer::Request {
            file: &dest,
            kind,
            asset_name: &asset.name,
            app,
            version: &update.tag,
        },
        opts,
        move |line| p(Progress::Log { line }),
    )
    .await?;
    Ok(report(outcome, &update.tag, dest, verified, manifest))
}

/// Runs a build plan the user confirmed, then installs the result.
pub async fn build_from_source(
    plan: &crate::source::BuildPlan,
    app: &TrackedApp,
    opts: installer::Options<'_>,
    progress: impl Fn(Progress) + Send + Sync + Clone + 'static,
) -> Result<InstallReport> {
    progress(Progress::Installing);
    let dirs = installer::UserDirs::detect()?;
    let p = progress.clone();
    let (outcome, manifest) = crate::source::build(plan, app, &dirs, opts.manifests, move |line| {
        p(Progress::Log { line })
    })
    .await?;
    Ok(report(outcome, &plan.source.label, plan.source_dir.clone(), false, manifest))
}

/// Fetches the install script and runs it. There is no published checksum to
/// verify against; the SHA-256 is logged so the run can be audited.
async fn run_install_script(
    url: &str,
    dir: &Path,
    update: &UpdateInfo,
    progress: impl Fn(Progress) + Send + Sync + Clone + 'static,
) -> Result<InstallReport> {
    // Settings saved before normalisation existed may still hold a pasted command.
    let url = crate::script::normalize(url)?
        .ok_or_else(|| Error::Installer("the install script URL is empty".into()))?;
    let url = url.as_str();
    let dest = dir.join(crate::script::file_name(Platform::current().os));
    progress(Progress::Downloading {
        downloaded: 0,
        total: None,
    });
    progress(Progress::Log {
        line: format!("Fetching install script {url}"),
    });
    let sha = crate::script::fetch(url, &dest).await?;
    progress(Progress::Log {
        line: format!("Install script SHA-256: {sha}"),
    });
    progress(Progress::Installing);
    let p = progress.clone();
    let outcome = installer::run_script(&dest, move |line| p(Progress::Log { line })).await?;
    Ok(report(outcome, &update.tag, dest, false, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{Arch, Os};

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            name: None,
            prerelease: false,
            draft: false,
            html_url: "u".into(),
            published_at: None,
            body: None,
            assets: crate::assets::tests::wordcraft_assets(),
        }
    }

    #[test]
    fn evaluates() {
        let p = Platform {
            os: Os::Linux,
            arch: Arch::X64,
        };
        let mut app = TrackedApp::new("storytold/wordcraft").unwrap();
        app.installed_version = Some("0.7.0".into());
        match evaluate(&app, &[release("v0.8.0")], p, None, |_| true) {
            CheckResult::Available(u) => {
                assert_eq!(u.asset.unwrap().name, "wordcraft-0.8.0-linux-x86_64.deb")
            }
            other => panic!("{other:?}"),
        }
        app.skipped_version = Some("v0.8.0".into());
        assert!(matches!(
            evaluate(&app, &[release("v0.8.0")], p, None, |_| true),
            CheckResult::Skipped { .. }
        ));
        app.installed_version = Some("0.8.0".into());
        assert!(matches!(
            evaluate(&app, &[release("v0.8.0")], p, None, |_| true),
            CheckResult::UpToDate { .. }
        ));
        app.installed_version = None;
        app.skipped_version = None;
        let riscv = Platform {
            os: Os::Linux,
            arch: Arch::X86,
        };
        assert!(matches!(
            evaluate(&app, &[release("v0.8.0")], riscv, None, |_| true),
            CheckResult::NoMatchingAsset { .. }
        ));
    }

    fn available(r: CheckResult) -> Box<UpdateInfo> {
        match r {
            CheckResult::Available(u) => u,
            other => panic!("expected an update, got {other:?}"),
        }
    }

    #[test]
    fn jumps_straight_to_highest() {
        let p = Platform {
            os: Os::Linux,
            arch: Arch::X64,
        };
        let mut app = TrackedApp::new("storytold/wordcraft").unwrap();
        app.installed_version = Some("0.5.0".into());
        let mut beta = release("v1.0.0-beta.1");
        beta.prerelease = true;
        let mut draft = release("v2.0.0");
        draft.draft = true;
        // Newest-published first, as GitHub lists them: a backport after the highest.
        let rs = [
            release("v0.7.5"),
            draft,
            beta,
            release("v0.9.0"),
            release("v0.8.0"),
            release("v0.6.0"),
            release("v0.5.0"),
            release("v0.4.0"),
        ];

        let u = available(evaluate(&app, &rs, p, None, |_| true));
        assert_eq!(u.tag, "v0.9.0");
        assert_eq!(u.intermediate_tags, ["v0.8.0", "v0.7.5", "v0.6.0"]);

        app.include_prerelease = true;
        let u = available(evaluate(&app, &rs, p, None, |_| true));
        assert_eq!(u.tag, "v1.0.0-beta.1");
        assert_eq!(
            u.intermediate_tags.first().map(String::as_str),
            Some("v0.9.0")
        );
        app.include_prerelease = false;

        // Skipping v0.9.0 suppresses it and everything below, but not a later v0.10.0.
        app.skipped_version = Some("v0.9.0".into());
        assert!(matches!(
            evaluate(&app, &rs, p, None, |_| true),
            CheckResult::Skipped { .. }
        ));
        let mut newer = rs.to_vec();
        newer.insert(0, release("v0.10.0"));
        assert_eq!(available(evaluate(&app, &newer, p, None, |_| true)).tag, "v0.10.0");

        assert!(matches!(
            evaluate(&app, &[], p, None, |_| true),
            CheckResult::NoRelease
        ));
    }

    #[test]
    fn install_script_replaces_asset() {
        let mut app = TrackedApp::new("zed-industries/zed").unwrap();
        app.install_script.linux = Some("https://zed.dev/install.sh".into());
        app.installed_version = Some("0.7.0".into());
        // No asset matches this CPU, yet the script makes the update installable.
        let x86 = Platform {
            os: Os::Linux,
            arch: Arch::X86,
        };
        let u = available(evaluate(&app, &[release("v0.8.0")], x86, None, |_| true));
        assert_eq!(
            u.install_script.as_deref(),
            Some("https://zed.dev/install.sh")
        );
        assert!(u.asset.is_none());
        // A script set only for Linux does not apply on Windows.
        let win = Platform {
            os: Os::Windows,
            arch: Arch::X64,
        };
        let r = evaluate(&app, &[release("v0.8.0")], win, None, |_| true);
        if let CheckResult::Available(u) = r {
            assert!(u.install_script.is_none());
        }
    }
}
