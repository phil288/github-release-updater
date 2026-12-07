import { api, errorText } from "./api";
import { emptyProgress, store, type InstallProgress } from "./store.svelte";
import type { InstallReport, TrackedApp } from "./types";

/** Reloads settings and install manifests after an install or uninstall. */
export async function refreshInstalled() {
  [store.settings, store.manifests] = await Promise.all([api.getSettings(), api.getManifests()]);
}

/**
 * Runs an install and tracks it in `store.progress[appId]`, which the Updates
 * page renders. Live output arrives through the install-progress events
 * handled in App.svelte. Returns the final stage.
 */
export async function trackInstall(
  appId: string,
  appName: string,
  firstLine: string,
  run: () => Promise<InstallReport>,
): Promise<InstallProgress["stage"]> {
  const p = store.progress[appId] ?? emptyProgress();
  p.stage = "downloading";
  p.message = null;
  p.log.push(firstLine);
  store.progress[appId] = p;
  try {
    const report = await run();
    const live = store.progress[appId];
    switch (report.outcome.kind) {
      case "installed":
      case "installed_reboot_required":
        live.stage = "done";
        live.message =
          `${appName} ${report.tag} installed` +
          (report.outcome.kind === "installed_reboot_required" ? " — restart required." : ".") +
          (report.commands.length ? ` Run it with: ${report.commands.join(", ")}` : "");
        break;
      case "cancelled":
        live.stage = "cancelled";
        live.message = "Installation cancelled.";
        break;
      case "failed":
        live.stage = "failed";
        live.message = report.outcome.message;
        break;
    }
    await refreshInstalled();
  } catch (e) {
    const live = (store.progress[appId] ??= emptyProgress());
    live.stage = "failed";
    live.message = errorText(e);
  }
  return store.progress[appId].stage;
}

/**
 * Downloads the source of a pending source build and asks the user to
 * confirm the exact build commands. Returns the confirmed plan id, or null.
 */
export async function confirmSourceBuild(appId: string, appName: string): Promise<string | null> {
  const p = emptyProgress();
  p.stage = "installing";
  p.log.push(`Preparing to build ${appName} from source: downloading the code (nothing is run yet)…`);
  store.progress[appId] = p;
  let plan;
  try {
    plan = await api.prepareSourceBuild(appId);
  } catch (e) {
    p.stage = "failed";
    p.message = errorText(e);
    return null;
  }
  const ok = await new Promise<boolean>((resolve) => {
    store.buildConfirm = { appName, plan, resolve };
  });
  store.buildConfirm = null;
  if (!ok) {
    const live = store.progress[appId];
    live.stage = "cancelled";
    live.message = "Build cancelled; nothing from the repository was run.";
    return null;
  }
  return plan.id;
}

/** Installs the latest release of a tracked app now, and shows its progress on the Updates page. */
export async function installLatest(app: TrackedApp, appName: string) {
  store.page = "updates";
  let planId: string | null = null;
  try {
    const preview = await api.previewApp(app);
    if (preview?.source && !preview.selected && !preview.install_script) {
      planId = await confirmSourceBuild(app.id, appName);
      if (!planId) return store.progress[app.id]?.stage ?? "cancelled";
    }
  } catch {
    // The install itself reports what is wrong.
  }
  const first = planId ? `Building ${appName} from source…` : `Installing the latest release of ${appName}…`;
  return trackInstall(app.id, appName, first, () => api.installApp(app.id, planId));
}
