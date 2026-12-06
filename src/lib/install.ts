import { api, errorText } from "./api";
import { emptyProgress, store, type InstallProgress } from "./store.svelte";
import type { InstallReport } from "./types";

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
  const p = emptyProgress();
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
          (report.outcome.kind === "installed_reboot_required" ? " — restart required." : ".");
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
    store.settings = await api.getSettings();
  } catch (e) {
    const live = (store.progress[appId] ??= emptyProgress());
    live.stage = "failed";
    live.message = errorText(e);
  }
  return store.progress[appId].stage;
}

/** Installs the latest release of a tracked app now, and shows its progress on the Updates page. */
export function installLatest(appId: string, appName: string) {
  store.page = "updates";
  return trackInstall(appId, appName, `Installing the latest release of ${appName}…`, () => api.installApp(appId));
}
