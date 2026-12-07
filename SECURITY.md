# Security policy

GitHub Release Updater downloads installers from the internet and runs them with
administrator rights, so security reports are taken seriously.

## Reporting a vulnerability

Report privately through
[GitHub Security Advisories](https://github.com/phil288/github-release-updater/security/advisories/new).
Do not open a public issue. Include the version, OS, and steps to reproduce.

You can expect a first answer within 7 days. Fixes ship in a new release, and the
advisory is published once users can update.

## Supported versions

Only the latest release receives security fixes.

## Scope

In scope, for example:

* Installing a file that does not come from the tracked repository's GitHub release
  (download host allow-list, redirect handling, file naming).
* Bypassing SHA-256 verification when a checksum is published.
* Leaking the GitHub token or the Backblaze B2 application key (they must never appear
  in backups, logs or the UI).
* Privilege escalation through the `pkexec` / `msiexec` / `snap` install and uninstall paths.
* Archive extraction writing outside the app's own directory (`..` paths, links), or
  uninstall deleting files the app did not create.
* A source build starting without the user's confirmation of the shown commands, or running
  commands other than the ones shown.

Out of scope: a tracked project that publishes a malicious release. The app installs
what the repository owner publishes; only track repositories you trust.

## How installs are protected

* HTTPS only; downloads and redirects restricted to GitHub hosts.
* SHA-256 verified from the GitHub asset digest, `<asset>.sha256` or `SHA256SUMS*`, or
  SHA-512 from `.sha512`, `SHA512SUMS` or electron-builder `latest*.yml`, when available. Enable *Only install releases that publish a SHA-256 checksum* to refuse
  releases without one.
* Every install and uninstall needs your approval in the window. `.deb`, `.snap`, `.msi` and
  setup programs that require it then show the OS's own elevation prompt (polkit password on
  Ubuntu, UAC on Windows); AppImages, archives, portable apps, Flatpak `--user` and MSIX
  packages install into your home folder without elevation.
* Archives are extracted with `..` paths, absolute paths and escaping links refused. Uninstall
  deletes only the app's own directory and the links / launchers recorded at install time;
  an existing command in `~/.local/bin` that this app did not create is never replaced.
* Source builds (only when no release file fits) download the source, then show the build
  system, revision and exact commands; nothing runs until you confirm that plan, the build runs
  as your user without a shell, and automatic updates never build from source.
* Release packages of this app are built by GitHub Actions on GitHub-hosted runners and
  published with `SHA256SUMS.txt`.
