// Mirrors the serde types in crates/updater-core and src-tauri.

export interface Asset {
  name: string;
  browser_download_url: string;
  size: number;
  digest: string | null;
}

export interface TrackedApp {
  id: string;
  repo: string;
  name: string | null;
  enabled: boolean;
  include_prerelease: boolean;
  asset_pattern: { linux: string | null; windows: string | null };
  package_name: string | null;
  windows_display_name: string | null;
  installed_version: string | null;
  skipped_version: string | null;
  /** Included in automatic installs when `Settings.auto_update` is on. */
  auto_update: boolean;
  /** HTTPS URL of a script run instead of installing a release asset. */
  install_script: { linux: string | null; windows: string | null };
}

export type MsiUi = "passive" | "full";

export type AppsView = "list" | "cards";

export interface Settings {
  schema_version: number;
  check_interval_hours: number;
  autostart: boolean;
  open_window_on_update: boolean;
  auto_update: boolean;
  msi_ui: MsiUi;
  require_checksum: boolean;
  apps_view: AppsView;
  apps: TrackedApp[];
}

export interface B2Config {
  key_id: string;
  bucket: string;
  /** Folder inside the bucket, normalised to `a/b/`; empty for the root. */
  prefix: string;
  auto_backup: boolean;
}

export interface B2State {
  config: B2Config;
  has_key: boolean;
}

export interface B2TestReport {
  bucket: string;
  location: string;
  backups_found: number;
  missing_capabilities: string[];
  prefix_problem: string | null;
}

export interface RemoteBackup {
  file_id: string;
  file_name: string;
  size: number;
  /** Milliseconds since the Unix epoch. */
  uploaded_at: number;
}

export type ImportMode = "replace" | "merge";

/** Release asset format (mirrors `assets::AssetKind`). */
export type AssetKind =
  | "deb"
  | "rpm"
  | "app_image"
  | "snap"
  | "flatpak"
  | "tarball"
  | "zip"
  | "binary"
  | "msi"
  | "msix"
  | "setup_exe"
  | "portable_exe";

export type BuildSystem = "cargo" | "go" | "c_make" | "meson" | "autotools" | "make" | "python" | "node" | "dotnet";

/** Source revision built when no release asset fits this machine. */
export interface SourceRef {
  git_ref: string;
  commit: string | null;
  is_tag: boolean;
  label: string;
  system: BuildSystem;
  submodules: boolean;
}

export interface BuildPlan {
  id: string;
  app_id: string;
  repo: string;
  source: SourceRef;
  system_label: string;
  source_dir: string;
  prefix: string;
  commands: string[];
  missing: { tool: string; hint: string }[];
  blockers: string[];
  warnings: string[];
}

/** What an installation by this app put on the machine. */
export interface Manifest {
  kind: AssetKind;
  source_build: string | null;
  version: string;
  root: string | null;
  files: string[];
  package: string | null;
  path_entry: string | null;
  windows_display_name: string | null;
  setup: string | null;
  commands: string[];
}

export interface UpdateInfo {
  app_id: string;
  app_name: string;
  repo: string;
  installed_version: string | null;
  tag: string;
  release_name: string | null;
  html_url: string;
  published_at: string | null;
  notes: string | null;
  prerelease: boolean;
  /** `null` when installed by `install_script` or built from `source`. */
  asset: Asset | null;
  asset_kind: AssetKind | null;
  install_script: string | null;
  /** Built from source after the user confirms the build plan. */
  source: SourceRef | null;
  release_assets: Asset[];
  /** Releases jumped over, newest first. */
  intermediate_tags: string[];
}

export type CheckResult =
  | { status: "up_to_date"; tag: string }
  | { status: "skipped"; tag: string }
  | ({ status: "available" } & UpdateInfo)
  | { status: "no_release" }
  | { status: "no_matching_asset"; tag: string; assets: string[] }
  | { status: "error"; message: string };

export interface Status {
  pending: UpdateInfo[];
  results: Record<string, CheckResult>;
  last_check: number | null;
  checking: boolean;
  installing: string | null;
}

export type Progress =
  | { stage: "downloading"; downloaded: number; total: number | null }
  | { stage: "verifying" }
  | { stage: "installing" }
  | { stage: "log"; line: string };

export type ProgressEvent = Progress & { app_id: string };

/** Sent when any install ends, including automatic ones. */
export interface FinishedEvent {
  app_id: string;
  stage: "done" | "cancelled" | "failed";
  message: string;
}

export type Outcome =
  | { kind: "installed" }
  | { kind: "installed_reboot_required" }
  | { kind: "uninstalled" }
  | { kind: "uninstalled_reboot_required" }
  | { kind: "cancelled" }
  | { kind: "failed"; code: number | null; message: string };

export interface InstallReport {
  outcome: Outcome;
  tag: string;
  file: string;
  verified: boolean;
  package_name: string | null;
  windows_display_name: string | null;
  kind: AssetKind | null;
  commands: string[];
}

export interface Preview {
  tag: string;
  selected: string | null;
  selected_kind: AssetKind | null;
  /** Installs into the user's home: no password / UAC prompt. */
  user_space: boolean;
  installer_assets: string[];
  install_script: string | null;
  checksum: string | null;
  source: SourceRef | null;
}

export interface Platform {
  os: "linux" | "windows";
  arch: "x64" | "arm64" | "x86" | "other";
}

export type Page = "updates" | "apps" | "settings";

const KIND_LABELS: Record<AssetKind, string> = {
  deb: ".deb package",
  rpm: ".rpm package",
  app_image: "AppImage",
  snap: "snap package",
  flatpak: "Flatpak bundle",
  tarball: "archive",
  zip: "zip archive",
  binary: "executable",
  msi: "MSI installer",
  msix: "MSIX package",
  setup_exe: "setup program",
  portable_exe: "portable app",
};

export function kindLabel(kind: AssetKind | null | undefined): string {
  return kind ? KIND_LABELS[kind] : "package";
}

/** Formats installed with a password (polkit) or UAC prompt. */
export function needsElevation(kind: AssetKind | null | undefined): boolean {
  return kind === "deb" || kind === "snap" || kind === "msi" || kind === "setup_exe" || kind == null;
}
