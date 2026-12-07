<div align="center">

<img src="assets/icon.svg" alt="GitHub Release Updater logo" width="96" height="96" />

# GitHub Release Updater

**Install and auto-update any app from its GitHub repository URL, on Ubuntu and Windows.**

A small tray app: paste a repository URL and it picks the right release file for your system
(`.deb`, AppImage, Flatpak, snap, archive or binary on Ubuntu; `.msi`, setup `.exe`, MSIX or
portable zip on Windows), verifies it and installs it. When a project publishes no package for
your system, it can build it from source after you review the exact commands. New releases are
installed when you click Install. Think *Obtainium*, for the desktop.

[![CI](https://github.com/phil288/github-release-updater/actions/workflows/ci.yml/badge.svg)](https://github.com/phil288/github-release-updater/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/phil288/github-release-updater?sort=semver)](https://github.com/phil288/github-release-updater/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/phil288/github-release-updater/total)](https://github.com/phil288/github-release-updater/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-Ubuntu%20%7C%20Windows-informational)

[**Download**](https://github.com/phil288/github-release-updater/releases/latest) ·
[Website](https://phil288.github.io/github-release-updater/) ·
[Report a bug](https://github.com/phil288/github-release-updater/issues/new/choose)

<img src="assets/screenshots/updates.png" alt="Updates page showing new versions of draw.io and LocalSend ready to install" width="720" />

</div>

## Why

Plenty of good apps and command-line tools ship only as files on their GitHub releases page:
no apt repository, no Microsoft Store, no built-in updater. You install them once and quietly
fall behind. GitHub Release Updater installs them from just the repository URL, keeps track of
them and installs new versions, after you approve.

## Features

- **Install from a URL.** Paste `https://github.com/owner/name` (any github.com URL, `owner/name`
  or a `git@` / `ssh://` clone URL). Checks every 6 hours (configurable) and on demand.
- **Install new apps too.** Add a repository you have not installed yet (e.g. `upscayl/upscayl`)
  and click *Add and install* to get its latest release right away; it is then kept up to date.
- **Picks the right file.** Recognises the OS and CPU in asset names (`x86_64-unknown-linux-gnu`,
  `linux_amd64`, `win-x64`, `aarch64`…), drops macOS/BSD/other-CPU builds, debug symbols and
  source archives, prefers glibc over musl, and then the best format for your system:

  | | In order of preference | Password / UAC prompt |
  |---|---|---|
  | **Ubuntu** | `.deb` → AppImage → Flatpak bundle → `.snap` → `.tar.gz`/`.tar.xz`/`.tar.zst`/`.zip` → bare executable | only `.deb` and `.snap` |
  | **Windows** | `.msi` → setup `.exe` (NSIS, Inno Setup, WiX Burn, Squirrel: run silently) → MSIX/AppX → `.zip` → portable `.exe` | `.msi`, and setup programs that require it |

  Archives, AppImages and portable apps go into your home folder: commands are linked into
  `~/.local/bin` (Ubuntu) or added to your user `PATH` (Windows), desktop apps get a menu entry
  or Start Menu shortcut. A per-app regex overrides the choice.
- **Builds from source when nothing fits.** If a repository has no release, no package for your
  system, or only tags, the app detects its build system (Cargo, Go, CMake, Meson, Autotools,
  Make, Python, npm, .NET), downloads the source and shows you the exact commands. Nothing runs
  until you click *Build and install*; it runs as your user, never elevated, and is never started
  by automatic updates.
- **Straight to the latest version.** Skips the releases in between, and re-checks right before
  installing so a release published in the meantime is not missed.
- **Verified downloads.** SHA-256 from GitHub's asset `digest`, `<asset>.sha256` or `SHA256SUMS*`,
  SHA-512 from `.sha512` / `SHA512SUMS` or electron-builder's `latest*.yml`. HTTPS only, GitHub hosts
  only; interrupted downloads resume.
- **You stay in control.** A desktop notification announces updates; nothing installs until you
  click Install and approve the OS prompt. Or turn on *Install updates automatically* (off by
  default, per-app opt-out) to start installs right after a check; the OS prompt still appears.
  - Ubuntu: `pkexec apt-get install ./file.deb`, polkit password dialog, live apt output.
  - Windows: `msiexec /i file.msi /passive` started elevated, UAC prompt, MSI progress window.
  - Home-folder formats (AppImage, archives, portable apps, Flatpak `--user`, MSIX) need no prompt.
- **Install scripts.** For projects that install with a script on their own site
  (e.g. `curl -f https://zed.dev/install.sh | sh`), set the script's HTTPS URL per app: new
  GitHub releases are still detected, and the update runs the script as your user (`sh`, or
  PowerShell on Windows) instead of installing an asset.
- **Uninstall** tracked apps from the same window, whatever the format: `apt-get remove`,
  `msiexec /x`, `snap remove`, `flatpak uninstall`, `Remove-AppxPackage`, the setup program's own
  uninstaller, or removal of exactly the files the app created.
- **Backup and restore** settings as JSON, or automatically to **Backblaze B2**. The GitHub token
  and B2 key are stored separately and never written to backups.
- **Quiet.** Starts at login, minimized to the tray. Built with Rust and Tauri. No telemetry, no account.

<table>
  <tr>
    <td><img src="assets/screenshots/apps.png" alt="Applications page with tracked apps as cards" /></td>
    <td><img src="assets/screenshots/settings.png" alt="Settings page with check interval, token and backups" /></td>
  </tr>
</table>

## Install

**Ubuntu / Debian, one line** (downloads the latest `.deb`, checks its SHA-256, installs it with apt):

```bash
curl -fsSL https://raw.githubusercontent.com/phil288/github-release-updater/main/scripts/install.sh | bash
```

Or by hand:

| OS | Get it |
|---|---|
| **Ubuntu 22.04+ / Debian** (x64) | Download `gh-release-updater_<version>_amd64.deb` from the [latest release](https://github.com/phil288/github-release-updater/releases/latest), then `sudo apt install ./gh-release-updater_*_amd64.deb` |
| **Windows 10 / 11** (x64) | Download `gh-release-updater_<version>_x64.msi` from the [latest release](https://github.com/phil288/github-release-updater/releases/latest) and run it. The installer is not code-signed yet, so SmartScreen asks once: *More info → Run anyway*. |

Each release includes `SHA256SUMS.txt` to verify your download. To build from source instead,
see [docs/development.md](docs/development.md).

## Usage

1. Open the app from the tray and go to **Applications**.
2. Paste a repository URL, e.g. `https://github.com/jgraph/drawio-desktop` or
   `https://github.com/BurntSushi/ripgrep`. The editor shows which file it will install and how.
   The app detects the installed version when it can. If it is not installed yet, click *Add and install*
   (or *Install* on its card later). For a source build you first review the build commands.
3. When a new release appears, you get a notification and the **Updates** page opens.
   Click **Install**, or **Skip this version**.

Add `phil288/github-release-updater` itself to keep the updater up to date.

**GitHub token (optional).** Without a token GitHub allows 60 API requests per hour, enough for
dozens of apps. A [fine-grained token](https://github.com/settings/personal-access-tokens/new)
with no permissions raises this to 5,000. It is stored only on your machine.

## FAQ

<details>
<summary>The app picks the wrong asset, or none.</summary>

Set a regex for Linux and/or Windows in the app's settings on the Applications page, and please
[report it](https://github.com/phil288/github-release-updater/issues/new?template=asset_not_detected.yml)
so the default rules get better.
</details>

<details>
<summary>Which formats are supported?</summary>

Ubuntu/Debian: `.deb`, AppImage, Flatpak bundles (`.flatpak`, `.flatpakref`), `.snap` files,
`.tar.*` / `.zip` archives and bare executables. Windows: `.msi`, setup `.exe`, MSIX/AppX, `.zip`
and portable `.exe`. Plus source builds. `.rpm`, macOS and other systems are not supported.
AppImages need `libfuse2` to start quickly (`sudo apt install libfuse2t64`); without it they start
in extract-and-run mode. Source builds need the project's toolchain installed (the app tells you
which one and how to install it).
</details>

<details>
<summary>Is it safe to auto-install from GitHub?</summary>

The app installs what the repository owner publishes, so track only projects you trust. A source
build additionally runs the project's own build scripts on your machine (as your user): the app
always shows the commands and asks first, and never builds during automatic updates.
Downloads are HTTPS-only from GitHub hosts and checksum-verified when the release publishes a
checksum; turn on *Only install releases that publish a SHA-256 checksum* to require one.
See [SECURITY.md](SECURITY.md).
</details>

<details>
<summary>Where are settings stored, and how do I uninstall?</summary>

Settings live in `~/.config/dev.phil.gh-release-updater/` (Ubuntu) or
`%APPDATA%\dev.phil.gh-release-updater\` (Windows); see
[data locations](docs/development.md#data-locations). Uninstall with
`sudo apt remove gh-release-updater` or from *Settings → Apps* on Windows.
</details>

## Contributing

Bug reports, asset-detection reports and pull requests are welcome. Read
[CONTRIBUTING.md](CONTRIBUTING.md) to get started, and [SECURITY.md](SECURITY.md) to report a
vulnerability privately.

```bash
npm install
npm run tauri dev
cargo test --workspace && npm run check
```

| Path | Contents |
|---|---|
| `crates/updater-core` | GUI-free logic: repo parsing, versions, asset selection, GitHub client, download + checksum, installers, backup. Unit-tested. |
| `src-tauri` | Tauri 2 shell: tray, scheduler, notifications, commands. |
| `src` | Svelte 5 UI (Updates, Applications, Settings). |
| `site` | Landing page published to GitHub Pages. |
| `docs/tasks` | Decision records. |

## License

[MIT](LICENSE). GitHub Release Updater is not affiliated with or endorsed by GitHub, Inc.
