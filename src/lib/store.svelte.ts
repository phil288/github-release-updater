import type { BuildPlan, Manifest, Page, Platform, Settings, Status } from "./types";

/** A source build waiting for the user's decision. */
export interface BuildConfirmation {
  appName: string;
  plan: BuildPlan;
  resolve: (confirmed: boolean) => void;
}

export interface InstallProgress {
  stage: "downloading" | "verifying" | "installing" | "done" | "cancelled" | "failed";
  downloaded: number;
  total: number | null;
  log: string[];
  message: string | null;
}

export const store = $state({
  page: "updates" as Page,
  settings: null as Settings | null,
  status: null as Status | null,
  platform: null as Platform | null,
  progress: {} as Record<string, InstallProgress>,
  manifests: {} as Record<string, Manifest>,
  buildConfirm: null as BuildConfirmation | null,
});

export function emptyProgress(): InstallProgress {
  return { stage: "downloading", downloaded: 0, total: null, log: [], message: null };
}
