# Install any repository from its URL

- **Date:** 2026-12-07
- **Branch:** `main` (uncommitted when written)
- **Status:** done on Linux; Windows paths compile-checked, not run

## Context
The app should download and install any GitHub repository that can run on Ubuntu or Windows,
given only its URL. Before this change it handled exactly one format per OS: every asset was
filtered to `.deb` (Linux) or `.msi` (Windows) and handed to apt / msiexec. AppImages, CLI
tarballs, NSIS setups, portable zips, snaps, Flatpaks, and repositories with only tags or only
source all ended in "no matching asset" / "no release".

## Decisions
- **One scorer over every format** (`assets.rs`): `classify()` gives each asset an `AssetKind`;
  `os_of()` / `arch_of()` drop other OSes and CPUs; the kind's rank per OS dominates
  (Ubuntu `.deb` > AppImage > Flatpak > snap > tar > zip > bare binary; Windows `.msi` > setup
  `.exe` > MSIX > zip > tar > portable `.exe`), then CPU match, OS match, glibc over musl,
  `msvc` over `gnu` on Windows. Archives naming neither OS nor CPU are treated as source.
  `kind_usable()` skips formats whose tool is missing (no flatpak → no Flatpak bundle).
- **`.exe` decided twice**: by name (`setup`/`install` → setup program) and after download by
  sniffing for NSIS / Inno / Burn / Squirrel markers, so `upscayl-2.11.5-win.exe` installs
  silently instead of being treated as a portable app.
- **User-space installs** (`installer/userspace.rs`) for AppImage / archives / bare and
  portable executables: one directory per app under `~/.local/share/gh-release-updater/apps`
  (`%LOCALAPPDATA%\gh-release-updater\apps`), replaced atomically on update; commands linked
  into `~/.local/bin` (never replacing a file this app did not create), desktop entry for
  AppImages and Electron-style trees, Start Menu shortcut / user PATH on Windows.
- **Install manifest** (`installed.rs`, `<config>/installs/<app-id>.json`) records what each
  install created. It drives version detection for formats without a package database, and
  uninstall for every format.
- **Source builds need a confirmed plan** (`source.rs`): `prepare()` downloads the source
  (tarball, or `git clone --recurse-submodules` when the repo uses submodules and git exists)
  and computes the exact argv per build system; nothing from the repository runs. The UI shows
  the commands; `install_*` only builds with the id of the plan the user confirmed, and refuses
  if a newer revision appeared since. Automatic updates skip source builds. Builds run
  unelevated, without a shell, into the app's own directory; the previous version is restored
  if a step fails.
- **Fallback order**: release asset → install script → source of the highest release's tag →
  highest version tag → default branch HEAD (`branch@sha7`, a new commit is a new version).
- **Pure-Rust decompressors** (`ruzstd`, `lzma-rs`, `libbz2-rs-sys` via `bzip2`): no C
  toolchain needed, so `cargo check --target x86_64-pc-windows-gnu` works from Linux.

## Rejected alternatives
- Installing `.rpm` through `alien` on Ubuntu: fragile and needs root; `.rpm` is never picked.
- Installing missing toolchains automatically for source builds: the plan names the missing
  tool and the command to install it instead.
- Running source builds automatically after the first confirmation: every revision is new
  code, so every build asks.

## What changed
- `crates/updater-core`: `assets.rs` (rewrite), new `archive.rs`, `installed.rs`, `source.rs`,
  `installer/userspace.rs`; `installer/{mod,linux,windows}.rs` (dispatch per kind, snap,
  Flatpak, setup programs, MSIX, generic elevated/non-elevated ShellExecute), `check.rs`
  (kinds, source fallback, build pipeline), `github.rs` (tags, repo info, branch head,
  root listing, second page), `checksum.rs` (SHA-512, `latest*.yml`, single-entry fix),
  `download.rs` (resume, stall timeout, size check, codeload host), `detect.rs`
  (manifest-based detection, registry uninstall strings), `repo.rs` (case-insensitive host,
  `ssh://`, `git://`; rejects one-segment foreign hosts), `version.rs` (versions rank above
  non-version tags such as `stable`).
- `src-tauri`: `prepare_source_build`, `get_manifests`, plan id on `install_app` /
  `install_update`, manifest dir, auto-update skips source builds.
- `src`: `ConfirmBuild.svelte`, format labels and "no password needed" hints, uninstall for
  manifest installs.
- `examples/e2e_userspace.rs`: real install → run → detect → uninstall in a temporary HOME.

## Evidence
- `cargo test --workspace`: 67 core tests pass (selection on ripgrep / fzf / yq / Obsidian /
  Upscayl / bat name sets, archive traversal refusal, xz / zstd / zip extraction, install →
  update → uninstall of an archive, foreign `~/.local/bin` entries left alone, build plans for
  Cargo workspaces / Go / Autotools, a full build-and-uninstall with a stub plan).
- `cargo clippy --all-targets` clean on Linux and on `--target x86_64-pc-windows-gnu`.
- `npm run check`: 0 errors.
- `examples/probe` against live GitHub picked: ripgrep/fzf/bat/gh/obsidian/upscayl → `.deb`;
  neovim → AppImage (was the `stable` tag before the version fix); yq/uv/lazygit → tarball;
  `antirez/kilo` → source build of `master@<sha>`; `tj/n`, `rupa/z` → source build of a tag.
- `examples/e2e_userspace` (temp HOME) installed, ran `--version`, detected and uninstalled
  lazygit 0.67.0, yq v4.54.3 (linked as `yq`), uv 0.13.13 (`uv` + `uvx`) and the neovim
  0.12.7 AppImage (desktop entry created); no leftovers after uninstall.

## Corrections
- yq's archive contains `yq_linux_amd64`; links are now named by the command (`yq`).
- uv ships `uv` and `uvx`; companions next to the main program are linked too.

## Left undone
- Windows: setup-program, MSIX, portable, PATH and shortcut paths are compile-checked only.
- A real source build was not run here (it executes third-party build scripts); only a stub
  plan was built in tests.
- `.deb`, snap and Flatpak installs were not run (they need a password prompt / flatpak).
- The landing page (`site/index.html`) still describes `.deb` / `.msi` only.

## How to verify
```bash
cargo test --workspace && npm run check
cargo run -p updater-core --example probe -- https://github.com/neovim/neovim
cargo run -p updater-core --example e2e_userspace -- astral-sh/uv
cargo run -p updater-core --example e2e_userspace -- tj/n --source   # runs n's Makefile
```
Then in `npm run tauri dev`: add `https://github.com/jesseduffield/lazygit` → *Add and install*;
add `https://github.com/antirez/kilo` → *Add and build* → review the plan → *Cancel* runs nothing.
