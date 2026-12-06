# Install apps from their latest release

- **Date:** 2026-12-06
- **Branch:** `main` (uncommitted)
- **Status:** done (mocked UI walked through; real pkexec install not run)

## Context
Tracking an app that is not installed yet (e.g. `upscayl/upscayl`) only queued it as an
"update" at the next check; there was no way to install it right away from the Applications page.

## Decisions
- New command `install_app(app_id)`: checks the app now, queues the result as pending, then reuses
  `install_pending` (same lock, re-check, download → verify → install, progress events, settings
  update). No new install pipeline.
- If an uninstall had disabled the app, a successful install re-enables it.
- UI: *Add and install vX* in the editor for a new app with no installed version and a matching
  asset or install script; an *Install* button on Applications cards with no installed version.
  Both switch to the Updates page, where progress already renders.
- Shared `src/lib/install.ts` (`trackInstall`) replaces the install bookkeeping that lived in
  `Updates.svelte`.
- The Applications card used `status.installing` to mean "uninstalling"; it now tracks the
  uninstall it started, so an install is not labelled "Uninstalling…".

## Rejected alternatives
- Installing automatically on add with no button: an elevation prompt appearing right after
  clicking *Add* is surprising, and the user may only want to track the repo.

## Evidence
- `cargo test --workspace`: 36 passed. `npm run check`: 0 errors. `cargo build -p gh-release-updater` ok.
- `probe -- upscayl/upscayl --download`: selects `upscayl-2.15.0-linux.deb`, downloads 249 MB; no
  checksum published.
- Demo harness with mocked IPC: *Add and install v2.15.0* shown, click lands on Updates with
  "upscayl v2.15.0 installed."; card *Install* button shown for an app added without installing.

## Left undone
- upscayl publishes SHA-512 in electron-builder `latest-linux.yml` / `latest.yml`, not SHA-256, so
  its downloads are unverified.
- Windows: upscayl ships only an NSIS `.exe`, which is not supported (MSI only).

## How to verify
```bash
cargo test --workspace && npm run check
npm run tauri dev   # Applications → add upscayl/upscayl → Add and install v2.15.0
```
