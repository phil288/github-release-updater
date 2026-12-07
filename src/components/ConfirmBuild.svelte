<script lang="ts">
  import { store } from "../lib/store.svelte";

  const c = $derived(store.buildConfirm);
  const blocked = $derived(!!c && c.plan.blockers.length > 0);
  const revision = $derived(
    c ? (c.plan.source.is_tag ? `tag ${c.plan.source.git_ref}` : `${c.plan.source.git_ref} at commit ${c.plan.source.commit?.slice(0, 12)}`) : "",
  );
</script>

{#if c}
  <div class="backdrop">
    <div class="dialog card" role="dialog" aria-modal="true" aria-labelledby="build-title">
      <h3 id="build-title">Build {c.appName} from source?</h3>
      <p class="small">
        <strong>{c.plan.repo}</strong> publishes no ready-made package for this system. It can be built from its
        source code ({revision}) with <strong>{c.plan.system_label}</strong>.
      </p>
      <div class="notice warn small">
        Building runs the project's own build scripts on this computer, as your user (no administrator rights).
        Only continue if you trust this repository.
      </div>

      <p class="small" style="margin-bottom: 4px">These commands will run in <code>{c.plan.source_dir}</code>:</p>
      <pre class="log">{c.plan.commands.join("\n") || "(none)"}</pre>
      <p class="small muted">Installed into <code>{c.plan.prefix}</code>; uninstall removes it.</p>

      {#each c.plan.warnings as w}<div class="notice small">{w}</div>{/each}
      {#if blocked}
        <div class="notice error small">
          The build cannot run yet:
          <ul>{#each c.plan.blockers as b}<li>{b}</li>{/each}</ul>
        </div>
      {/if}

      <div class="row" style="margin-top: 12px">
        <button class="primary" disabled={blocked} onclick={() => c.resolve(true)}>Build and install</button>
        <button onclick={() => c.resolve(false)}>Cancel</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.45);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 10;
    padding: 16px;
  }
  .dialog {
    max-width: 720px;
    width: 100%;
    max-height: 90vh;
    overflow: auto;
    margin: 0;
  }
  ul { margin: 4px 0 0 18px; padding: 0; }
</style>
