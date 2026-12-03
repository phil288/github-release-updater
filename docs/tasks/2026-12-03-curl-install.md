# One-line curl install

**Date:** 2026-12-03 · **Branch:** feat/curl-install

## Context
README told Ubuntu users to download the `.deb` by hand. Wanted a `curl … | bash` one-liner.

## Decisions
- Reuse `scripts/install.sh` (already had `--release OWNER/REPO`: latest `.deb`, SHA-256 from GitHub asset digest, `apt-get install`). No new script.
- Mode auto-detect: when the script is not a file next to `Cargo.toml` + `package.json` (i.e. piped from curl), default to release mode for `phil288/github-release-updater`. Inside a checkout the default stays build-from-source.
- Rejected: separate `get.sh`; GitHub Pages short URL (can add later, raw.githubusercontent works now).
- Windows one-liner (`irm … | iex`) left undone.

## Changes
- `scripts/install.sh`: `DEFAULT_REPO`, piped-mode detection, `usage()` works without a script file (`BASH_SOURCE` empty when piped).
- `README.md`: one-line install command in *Install*.

## Verify
```bash
bash -n scripts/install.sh
cat scripts/install.sh | bash -s -- --help      # short usage, no sed error
curl -fsSL https://raw.githubusercontent.com/phil288/github-release-updater/main/scripts/install.sh | bash   # after merge to main
```
