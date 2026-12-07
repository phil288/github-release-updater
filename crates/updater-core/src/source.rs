//! Building an app from source when its releases offer nothing installable
//! on this machine.
//!
//! Building runs the repository's own code (build scripts, Makefiles…) as the
//! current user, so it is never started without the user's explicit
//! confirmation of a [`BuildPlan`]: [`prepare`] downloads the source and lists
//! the exact commands, [`build`] runs exactly those. Nothing is elevated; the
//! result is installed into the app's own directory in the user's home and
//! exposed like an archive install (see [`crate::installer::userspace`]).

use crate::assets::Os;
use crate::config::TrackedApp;
use crate::installed::Manifest;
use crate::installer::{self, userspace, Outcome, UserDirs};
use crate::{archive, download, Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BuildSystem {
    Cargo,
    Go,
    CMake,
    Meson,
    Autotools,
    Make,
    Python,
    Node,
    Dotnet,
}

impl BuildSystem {
    pub fn label(self) -> &'static str {
        match self {
            BuildSystem::Cargo => "Rust (cargo)",
            BuildSystem::Go => "Go",
            BuildSystem::CMake => "CMake",
            BuildSystem::Meson => "Meson",
            BuildSystem::Autotools => "Autotools (configure / make)",
            BuildSystem::Make => "Makefile",
            BuildSystem::Python => "Python (pip)",
            BuildSystem::Node => "Node.js (npm)",
            BuildSystem::Dotnet => ".NET (dotnet)",
        }
    }

    /// Build system of a repository from the names at its root.
    pub fn detect(names: &[String], os: Os) -> Option<Self> {
        let has = |n: &str| names.iter().any(|x| x == n);
        let has_ext = |e: &str| names.iter().any(|x| x.to_ascii_lowercase().ends_with(e));
        if has("Cargo.toml") {
            Some(BuildSystem::Cargo)
        } else if has("go.mod") {
            Some(BuildSystem::Go)
        } else if has("CMakeLists.txt") {
            Some(BuildSystem::CMake)
        } else if has("meson.build") {
            Some(BuildSystem::Meson)
        } else if os == Os::Linux && (has("configure") || has("configure.ac") || has("autogen.sh")) {
            Some(BuildSystem::Autotools)
        } else if os == Os::Linux && (has("Makefile") || has("makefile") || has("GNUmakefile")) {
            Some(BuildSystem::Make)
        } else if has("pyproject.toml") || has("setup.py") {
            Some(BuildSystem::Python)
        } else if has("package.json") {
            Some(BuildSystem::Node)
        } else if has_ext(".csproj") || has_ext(".sln") || has_ext(".fsproj") {
            Some(BuildSystem::Dotnet)
        } else {
            None
        }
    }
}

/// The source revision to build.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceRef {
    /// Tag, or branch name for an untagged repository.
    pub git_ref: String,
    /// Exact commit, when known (always for a branch build).
    #[serde(default)]
    pub commit: Option<String>,
    /// True for a tag: versions compare as versions. False for a branch:
    /// a new commit is a new version.
    pub is_tag: bool,
    /// Version recorded after install: the tag, or `branch@1a2b3c4`.
    pub label: String,
    pub system: BuildSystem,
    /// The repository uses git submodules (not part of GitHub source archives).
    #[serde(default)]
    pub submodules: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Step {
    pub program: String,
    pub args: Vec<String>,
    /// Working directory, relative to the source directory.
    #[serde(default)]
    pub dir: String,
}

impl Step {
    fn new(dir: &str, program: &str, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            dir: dir.into(),
        }
    }

    /// Shell-like rendering for display only (steps never run through a shell).
    pub fn display(&self) -> String {
        let q = |s: &str| {
            if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:+@%,".contains(c)) {
                s.to_string()
            } else {
                format!("'{}'", s.replace('\'', "'\\''"))
            }
        };
        let mut out = String::new();
        if !self.dir.is_empty() && self.dir != "." {
            out.push_str(&format!("(in {}) ", self.dir));
        }
        out.push_str(&q(&self.program));
        for a in &self.args {
            out.push(' ');
            out.push_str(&q(a));
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MissingTool {
    pub tool: String,
    pub hint: String,
}

/// Everything the user confirms before a source build runs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildPlan {
    /// Identifies this plan; the build only runs with the same id.
    pub id: Uuid,
    pub app_id: Uuid,
    pub repo: String,
    pub source: SourceRef,
    pub system_label: String,
    pub source_dir: PathBuf,
    /// Installation directory (the app's own directory).
    pub prefix: PathBuf,
    pub steps: Vec<Step>,
    /// Display strings of [`Self::steps`].
    pub commands: Vec<String>,
    pub missing: Vec<MissingTool>,
    /// Reasons the build cannot run (missing tools included).
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

fn hint(tool: &str, os: Os) -> String {
    let linux = |pkg: &str| format!("sudo apt install {pkg}");
    match (os, tool) {
        (_, "cargo") => "Install Rust from https://rustup.rs".into(),
        (Os::Linux, "go") => linux("golang-go"),
        (Os::Linux, "cmake") => linux("cmake build-essential"),
        (Os::Linux, "meson") | (Os::Linux, "ninja") => linux("meson ninja-build build-essential"),
        (Os::Linux, "make") | (Os::Linux, "cc") => linux("build-essential"),
        (Os::Linux, "autoreconf") => linux("autoconf automake libtool"),
        (Os::Linux, "python3") => linux("python3 python3-venv"),
        (Os::Linux, "npm") => linux("npm"),
        (Os::Linux, "dotnet") => linux("dotnet-sdk-8.0"),
        (Os::Windows, "go") => "winget install GoLang.Go".into(),
        (Os::Windows, "cmake") => {
            "winget install Kitware.CMake (and Visual Studio Build Tools for a C/C++ compiler)".into()
        }
        (Os::Windows, "meson") | (Os::Windows, "ninja") => "pip install meson ninja".into(),
        (Os::Windows, "python") => "winget install Python.Python.3.12".into(),
        (Os::Windows, "npm") => "winget install OpenJS.NodeJS.LTS".into(),
        (Os::Windows, "dotnet") => "winget install Microsoft.DotNet.SDK.8".into(),
        (_, t) => format!("install {t}"),
    }
}

fn has_tool(tool: &str) -> bool {
    match tool {
        "cc" => ["cc", "gcc", "clang"].iter().any(|t| installer::which(t).is_some()),
        t => installer::which(t).is_some(),
    }
}

/// Bare file name for a program on `os`.
fn exe(name: &str, os: Os) -> String {
    if os == Os::Windows {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap_or_default()
}

/// Package directory of the binary crate to install in a Cargo project.
fn cargo_bin_crate(src: &Path, app: &TrackedApp) -> Option<String> {
    let is_bin = |dir: &Path| {
        let toml = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
        toml.contains("[package]") && (dir.join("src/main.rs").is_file() || toml.contains("[[bin]]"))
    };
    if is_bin(src) {
        return Some(".".into());
    }
    let repo = app.repo.split('/').nth(1).unwrap_or_default().to_ascii_lowercase();
    let mut found: Vec<String> = Vec::new();
    for parent in [src.to_path_buf(), src.join("crates"), src.join("cli"), src.join("bin")] {
        for e in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && is_bin(&p) {
                if let Ok(rel) = p.strip_prefix(src) {
                    found.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    found.sort();
    found.dedup();
    let name_of = |r: &String| r.rsplit('/').next().unwrap_or(r).to_ascii_lowercase();
    found
        .iter()
        .find(|r| name_of(r) == repo)
        .or_else(|| found.iter().find(|r| name_of(r).contains(&repo) || name_of(r) == "cli"))
        .or(if found.len() == 1 { found.first() } else { None })
        .cloned()
}

/// `(package path, command name)` of the Go main package to build.
fn go_main(src: &Path, app: &TrackedApp) -> Option<(String, String)> {
    let repo = app.repo.split('/').nth(1).unwrap_or("app").to_ascii_lowercase();
    let is_main = |dir: &Path| {
        std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            let p = e.path();
            p.extension().is_some_and(|x| x == "go")
                && !p.to_string_lossy().ends_with("_test.go")
                && std::fs::read_to_string(&p)
                    .is_ok_and(|t| t.lines().any(|l| l.trim() == "package main"))
        })
    };
    let cmd = src.join("cmd");
    if cmd.join(&repo).is_dir() && is_main(&cmd.join(&repo)) {
        return Some((format!("./cmd/{repo}"), repo));
    }
    if is_main(src) {
        return Some((".".into(), repo));
    }
    let mains: Vec<String> = std::fs::read_dir(&cmd)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir() && is_main(&e.path()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    match mains.as_slice() {
        [one] => Some((format!("./cmd/{one}"), one.clone())),
        _ => None,
    }
}

/// Builds the plan for an extracted source tree. Pure apart from reading
/// `src` and looking up tools on PATH, so it can be unit-tested.
pub fn plan_for(
    src: &Path,
    prefix: &Path,
    system: BuildSystem,
    app: &TrackedApp,
    os: Os,
) -> (Vec<Step>, Vec<&'static str>, Vec<String>, Vec<String>) {
    let p = prefix.to_string_lossy().to_string();
    let mut steps = Vec::new();
    let mut tools: Vec<&'static str> = Vec::new();
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    match system {
        BuildSystem::Cargo => {
            tools.push("cargo");
            match cargo_bin_crate(src, app) {
                Some(path) => {
                    let mut args = vec!["install", "--path", path.as_str(), "--root", p.as_str()];
                    if src.join("Cargo.lock").is_file() {
                        args.insert(1, "--locked");
                    }
                    steps.push(Step::new(".", "cargo", &args));
                }
                None => blockers.push("No binary crate found: this Cargo project only provides libraries.".into()),
            }
        }
        BuildSystem::Go => {
            tools.push("go");
            match go_main(src, app) {
                Some((pkg, name)) => {
                    let out = prefix.join("bin").join(exe(&name, os));
                    let out = out.to_string_lossy().to_string();
                    steps.push(Step::new(".", "go", &["build", "-trimpath", "-o", &out, &pkg]));
                }
                None => blockers.push("No Go main package found (looked in ./cmd/<name> and the root).".into()),
            }
        }
        BuildSystem::CMake => {
            tools.push("cmake");
            if os == Os::Linux {
                tools.push("cc");
            }
            let prefix_arg = format!("-DCMAKE_INSTALL_PREFIX={p}");
            steps.push(Step::new(".", "cmake", &["-S", ".", "-B", "build-gh-release-updater", "-DCMAKE_BUILD_TYPE=Release", &prefix_arg]));
            steps.push(Step::new(".", "cmake", &["--build", "build-gh-release-updater", "--config", "Release", "--parallel"]));
            steps.push(Step::new(".", "cmake", &["--install", "build-gh-release-updater", "--config", "Release"]));
        }
        BuildSystem::Meson => {
            tools.extend(["meson", "ninja"]);
            if os == Os::Linux {
                tools.push("cc");
            }
            let prefix_arg = format!("--prefix={p}");
            steps.push(Step::new(".", "meson", &["setup", "build-gh-release-updater", &prefix_arg, "--buildtype=release"]));
            steps.push(Step::new(".", "meson", &["compile", "-C", "build-gh-release-updater"]));
            steps.push(Step::new(".", "meson", &["install", "-C", "build-gh-release-updater"]));
        }
        BuildSystem::Autotools | BuildSystem::Make => {
            tools.extend(["make", "cc"]);
            let prefix_arg = format!("--prefix={p}");
            if src.join("configure").is_file() {
                steps.push(Step::new(".", "sh", &["./configure", &prefix_arg]));
            } else if src.join("autogen.sh").is_file() {
                tools.push("autoreconf");
                steps.push(Step::new(".", "sh", &["./autogen.sh"]));
                steps.push(Step::new(".", "sh", &["./configure", &prefix_arg]));
            } else if src.join("configure.ac").is_file() {
                tools.push("autoreconf");
                steps.push(Step::new(".", "autoreconf", &["-fi"]));
                steps.push(Step::new(".", "sh", &["./configure", &prefix_arg]));
            }
            let jobs = format!(
                "-j{}",
                std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2)
            );
            steps.push(Step::new(".", "make", &[&jobs]));
            let pv = format!("PREFIX={p}");
            let pl = format!("prefix={p}");
            steps.push(Step::new(".", "make", &[&pv, &pl, "install"]));
            if system == BuildSystem::Make && !read(src, "Makefile").contains("install") {
                warnings.push("The Makefile has no obvious install target; the install step may fail.".into());
            }
        }
        BuildSystem::Python => {
            let py = if os == Os::Windows { "python" } else { "python3" };
            tools.push(if os == Os::Windows { "python" } else { "python3" });
            steps.push(Step::new(".", py, &["-m", "venv", &p]));
            let pip = if os == Os::Windows {
                prefix.join("Scripts").join("pip.exe")
            } else {
                prefix.join("bin").join("pip")
            };
            let pip = pip.to_string_lossy().to_string();
            steps.push(Step::new(".", &pip, &["install", "--no-input", "."]));
            let meta = read(src, "pyproject.toml") + &read(src, "setup.py") + &read(src, "setup.cfg");
            if !(meta.contains("scripts") || meta.contains("entry_points") || meta.contains("console_scripts")) {
                warnings.push("No command entry points declared; the package may only be a library.".into());
            }
        }
        BuildSystem::Node => {
            tools.push("npm");
            let pkg = read(src, "package.json");
            if !pkg.contains("\"bin\"") {
                blockers.push("package.json declares no command (\"bin\"): this looks like a library or a web app, not an installable program.".into());
            }
            let npm = if os == Os::Windows { "npm.cmd" } else { "npm" };
            if src.join("package-lock.json").is_file() {
                steps.push(Step::new(".", npm, &["ci"]));
            } else {
                steps.push(Step::new(".", npm, &["install"]));
            }
            if pkg.contains("\"build\"") {
                steps.push(Step::new(".", npm, &["run", "build"]));
            }
            steps.push(Step::new(".", npm, &["install", "--global", "--install-links", "--prefix", &p, "."]));
        }
        BuildSystem::Dotnet => {
            tools.push("dotnet");
            let out = prefix.join("bin").to_string_lossy().to_string();
            steps.push(Step::new(".", "dotnet", &["publish", "-c", "Release", "-o", &out]));
        }
    }
    (steps, tools, blockers, warnings)
}

/// Directory a source revision is extracted into.
fn source_dir(cache: &Path, app: &TrackedApp, src: &SourceRef) -> PathBuf {
    let rev = src.commit.as_deref().unwrap_or(&src.git_ref);
    cache
        .join("src")
        .join(userspace::slug(app))
        .join(download::sanitize_file_name(rev))
}

/// Downloads the source of `src` and works out the build commands. Runs
/// nothing from the repository.
pub async fn prepare(
    app: &TrackedApp,
    src: &SourceRef,
    cache: &Path,
    dirs: &UserDirs,
    mut on_line: impl FnMut(String) + Send,
) -> Result<BuildPlan> {
    let os = crate::assets::Platform::current().os;
    let dir = source_dir(cache, app, src);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    let rev = src.commit.clone().unwrap_or_else(|| src.git_ref.clone());
    let mut warnings = Vec::new();

    let git = installer::which("git");
    if let (true, Some(git)) = (src.submodules, git) {
        // Source archives lack submodules: clone instead (git runs no code
        // from the repository during a clone).
        on_line(format!("Cloning {} at {} with submodules…", app.repo, src.git_ref));
        let url = format!("https://github.com/{}.git", app.repo);
        let mut cmd = tokio::process::Command::new(git);
        cmd.args(["-c", "core.hooksPath=/dev/null", "clone", "--depth", "1", "--recurse-submodules", "--shallow-submodules", "--branch"])
            .arg(&src.git_ref)
            .arg(&url)
            .arg(&dir);
        let (code, tail) = installer::run_streaming(cmd, "git", |_| {}).await?;
        if code != Some(0) {
            return Err(Error::Installer(format!(
                "git clone failed: {}",
                tail.last().cloned().unwrap_or_default()
            )));
        }
    } else {
        if src.submodules {
            warnings.push(
                "This repository uses git submodules, which GitHub source archives do not include; install git so they can be fetched, or the build may fail.".into(),
            );
        }
        let url = format!("https://api.github.com/repos/{}/tarball/{}", app.repo, rev);
        let archive = cache
            .join("src")
            .join(userspace::slug(app))
            .join(format!("{}.tar.gz", download::sanitize_file_name(&rev)));
        on_line(format!("Downloading the source of {} at {}…", app.repo, src.git_ref));
        let http = download::download_client()?;
        download::download(&http, &url, &archive, |_, _| {}).await?;
        let (a, d) = (archive.clone(), dir.clone());
        tokio::task::spawn_blocking(move || archive::extract(&a, &d))
            .await
            .map_err(|e| Error::Installer(e.to_string()))??;
        let _ = std::fs::remove_file(&archive);
    }

    let prefix = dirs.app_dir(app);
    let (steps, tools, mut blockers, w) = plan_for(&dir, &prefix, src.system, app, os);
    warnings.extend(w);
    let mut missing = Vec::new();
    for t in tools {
        if !has_tool(t) {
            missing.push(MissingTool {
                tool: t.into(),
                hint: hint(t, os),
            });
        }
    }
    for m in &missing {
        blockers.push(format!("{} is not installed ({})", m.tool, m.hint));
    }
    if steps.is_empty() && blockers.is_empty() {
        blockers.push("No build commands could be determined.".into());
    }
    Ok(BuildPlan {
        id: Uuid::new_v4(),
        app_id: app.id,
        repo: app.repo.clone(),
        source: src.clone(),
        system_label: src.system.label().into(),
        source_dir: dir,
        prefix,
        commands: steps.iter().map(Step::display).collect(),
        steps,
        missing,
        blockers,
        warnings,
    })
}

/// Runs a confirmed plan and installs the result. The previous version stays
/// in place until the new one is built and installed.
pub async fn build(
    plan: &BuildPlan,
    app: &TrackedApp,
    dirs: &UserDirs,
    manifests: &Path,
    on_line: impl FnMut(String) + Send + Clone + 'static,
) -> Result<(Outcome, Option<Manifest>)> {
    if !plan.blockers.is_empty() {
        return Err(Error::Installer(plan.blockers.join("; ")));
    }
    if plan.prefix != dirs.app_dir(app) || plan.app_id != app.id {
        return Err(Error::Installer("the build plan does not belong to this app".into()));
    }
    let prefix = &plan.prefix;
    let old = prefix.with_extension("old");
    // The build installs straight into the prefix (paths get baked in), so the
    // previous version moves aside and comes back if anything fails.
    if old.exists() {
        std::fs::remove_dir_all(&old)?;
    }
    let had_old = prefix.exists();
    if had_old {
        std::fs::rename(prefix, &old).map_err(|e| {
            Error::Installer(format!(
                "cannot replace {} (is the app still running?): {e}",
                prefix.display()
            ))
        })?;
    }
    std::fs::create_dir_all(prefix.parent().unwrap_or(prefix))?;
    let restore = || {
        let _ = std::fs::remove_dir_all(prefix);
        if had_old {
            let _ = std::fs::rename(&old, prefix);
        }
    };

    for step in &plan.steps {
        let mut log = on_line.clone();
        log(format!("$ {}", step.display()));
        let program = if step.program.contains(['/', '\\']) {
            PathBuf::from(&step.program)
        } else {
            installer::which(&step.program).unwrap_or_else(|| PathBuf::from(&step.program))
        };
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(&step.args).current_dir(plan.source_dir.join(&step.dir));
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let (code, tail) = match installer::run_streaming(cmd, &step.program, on_line.clone()).await {
            Ok(r) => r,
            Err(e) => {
                restore();
                return Err(e);
            }
        };
        if code != Some(0) {
            restore();
            return Ok((
                Outcome::Failed {
                    code,
                    message: format!(
                        "`{}` failed: {}",
                        step.display(),
                        tail.last().cloned().unwrap_or_default()
                    ),
                },
                None,
            ));
        }
    }
    if !prefix.exists() {
        restore();
        return Ok((
            Outcome::Failed {
                code: None,
                message: "the build finished but installed nothing".into(),
            },
            None,
        ));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&old);
    }

    let mut on_line = on_line;
    if let Some(prev) = Manifest::load(manifests, app.id) {
        for f in &prev.files {
            let _ = std::fs::remove_file(f);
        }
    }
    let mut manifest = Manifest::new(crate::assets::AssetKind::Tarball, &plan.source.label);
    manifest.source_build = Some(plan.system_label.clone());
    manifest.root = Some(prefix.clone());
    userspace::integrate(prefix, app, dirs, None, &mut manifest, &mut on_line)?;
    manifest.save(manifests, app.id)?;
    Ok((Outcome::Installed, Some(manifest)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn detects_build_systems() {
        assert_eq!(
            BuildSystem::detect(&names(&["README.md", "Cargo.toml", "Makefile"]), Os::Linux),
            Some(BuildSystem::Cargo)
        );
        assert_eq!(
            BuildSystem::detect(&names(&["configure.ac", "src"]), Os::Linux),
            Some(BuildSystem::Autotools)
        );
        assert_eq!(
            BuildSystem::detect(&names(&["configure.ac", "src"]), Os::Windows),
            None
        );
        assert_eq!(
            BuildSystem::detect(&names(&["App.sln"]), Os::Windows),
            Some(BuildSystem::Dotnet)
        );
        assert_eq!(BuildSystem::detect(&names(&["README.md"]), Os::Linux), None);
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn plans_cargo_workspace_and_go() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path();
        let app = TrackedApp::new("acme/widget").unwrap();
        write(src, "Cargo.toml", "[workspace]\nmembers=[\"crates/*\"]\n");
        write(src, "Cargo.lock", "");
        write(src, "crates/widget-core/Cargo.toml", "[package]\nname=\"widget-core\"\n");
        write(src, "crates/widget-core/src/lib.rs", "");
        write(src, "crates/widget/Cargo.toml", "[package]\nname=\"widget\"\n");
        write(src, "crates/widget/src/main.rs", "fn main(){}");
        let prefix = Path::new("/home/u/.local/share/gh-release-updater/apps/acme-widget");
        let (steps, tools, blockers, _) = plan_for(src, prefix, BuildSystem::Cargo, &app, Os::Linux);
        assert!(blockers.is_empty(), "{blockers:?}");
        assert_eq!(tools, ["cargo"]);
        assert_eq!(
            steps[0].display(),
            "cargo install --locked --path crates/widget --root /home/u/.local/share/gh-release-updater/apps/acme-widget"
        );

        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path();
        write(src, "go.mod", "module x");
        write(src, "cmd/widget/main.go", "package main\nfunc main(){}");
        write(src, "lib.go", "package widget");
        let (steps, _, blockers, _) = plan_for(src, prefix, BuildSystem::Go, &app, Os::Linux);
        assert!(blockers.is_empty());
        assert_eq!(steps[0].args.last().unwrap(), "./cmd/widget");
        assert!(steps[0].args.contains(&format!("{}/bin/widget", prefix.display())));
    }

    #[test]
    fn blocks_libraries() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path();
        let app = TrackedApp::new("acme/lib").unwrap();
        write(src, "package.json", "{\"name\":\"lib\",\"main\":\"index.js\"}");
        let (_, _, blockers, _) = plan_for(src, Path::new("/p"), BuildSystem::Node, &app, Os::Linux);
        assert!(!blockers.is_empty());
        write(src, "Cargo.toml", "[package]\nname=\"lib\"\n");
        write(src, "src/lib.rs", "");
        let (_, _, blockers, _) = plan_for(src, Path::new("/p"), BuildSystem::Cargo, &app, Os::Linux);
        assert!(!blockers.is_empty());
    }

    #[test]
    fn plans_autotools() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path();
        let app = TrackedApp::new("acme/tool").unwrap();
        write(src, "configure", "#!/bin/sh");
        write(src, "Makefile.in", "");
        let (steps, tools, _, _) = plan_for(src, Path::new("/p"), BuildSystem::Autotools, &app, Os::Linux);
        assert_eq!(steps[0].display(), "sh ./configure --prefix=/p");
        assert_eq!(steps.last().unwrap().display(), "make PREFIX=/p prefix=/p install");
        assert!(tools.contains(&"make"));
    }

    #[test]
    fn step_display_quotes() {
        let s = Step::new(".", "cmake", &["-DX=a b", "it's"]);
        assert_eq!(s.display(), "cmake '-DX=a b' 'it'\\''s'");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn builds_and_installs_with_a_make_plan() {
        // A tiny "project" whose install step copies a script into the prefix.
        let tmp = tempfile::tempdir().unwrap();
        let app = TrackedApp::new("acme/hello").unwrap();
        let src = tmp.path().join("src");
        write(&src, "hello", "#!/bin/sh\necho hello\n");
        let dirs = UserDirs {
            apps: tmp.path().join("apps"),
            bin: tmp.path().join("bin"),
            launchers: tmp.path().join("applications"),
        };
        let prefix = dirs.app_dir(&app);
        let plan = BuildPlan {
            id: Uuid::new_v4(),
            app_id: app.id,
            repo: app.repo.clone(),
            source: SourceRef {
                git_ref: "v1".into(),
                commit: None,
                is_tag: true,
                label: "v1".into(),
                system: BuildSystem::Make,
                submodules: false,
            },
            system_label: "test".into(),
            source_dir: src.clone(),
            prefix: prefix.clone(),
            steps: vec![
                Step::new(".", "mkdir", &["-p", &format!("{}/bin", prefix.display())]),
                Step::new(".", "install", &["-m", "755", "hello", &format!("{}/bin/hello-gru-test", prefix.display())]),
            ],
            commands: vec![],
            missing: vec![],
            blockers: vec![],
            warnings: vec![],
        };
        let manifests = tmp.path().join("m");
        let (outcome, manifest) = build(&plan, &app, &dirs, &manifests, |_| {}).await.unwrap();
        assert_eq!(outcome, Outcome::Installed);
        let manifest = manifest.unwrap();
        assert!(prefix.join("bin/hello-gru-test").is_file());
        assert_eq!(manifest.commands, ["hello-gru-test"]);
        userspace::uninstall(&manifest, &dirs, &mut |_| {}).unwrap();
        assert!(!prefix.exists());
        assert!(std::fs::symlink_metadata(dirs.bin.join("hello-gru-test")).is_err());
    }
}
