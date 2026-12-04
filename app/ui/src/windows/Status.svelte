<script lang="ts">
  import { onMount } from "svelte";
  import { getMenu, getStatus, openNotes, openWindow, syncNow, type MenuModel } from "../lib/api";

  const POLL_MS = 5000;

  let menu = $state<MenuModel | null>(null);
  let configError = $state<string | null>(null);
  let error = $state("");

  async function refresh() {
    try {
      menu = await getMenu();
      error = "";
    } catch (e) {
      error = String(e);
    }
  }

  async function sync() {
    try {
      await syncNow();
    } catch (e) {
      error = String(e);
    }
    await refresh();
  }

  function fix(section: string) {
    if (section === "checks") openWindow("checks");
    else openWindow("settings", section);
  }

  onMount(() => {
    refresh();
    getStatus().then((s) => (configError = s.config_error)).catch(() => {});
    // This window is also the app's face where there is no tray, so it keeps itself current.
    const timer = setInterval(refresh, POLL_MS);
    return () => clearInterval(timer);
  });
</script>

<h1>Vairë</h1>
{#if menu}
  <p class="line">{menu.status_line}</p>
  <ul>
    {#each menu.condition_lines as [text, section]}
      <li><button class="link" onclick={() => fix(section)}>{text}</button></li>
    {/each}
  </ul>
{/if}
{#if configError}<p class="warn">{configError}</p>{/if}
{#if error}<p class="fail">{error}</p>{/if}
<div class="buttons">
  <button onclick={sync} disabled={menu ? !menu.sync_enabled : true}>{menu?.sync_label ?? "Sync now"}</button>
  <button onclick={() => openNotes().catch((e) => (error = String(e)))}>Open notes folder</button>
  <button onclick={() => openWindow("settings")}>Settings…</button>
  <button onclick={() => openWindow("checks")}>Run checks…</button>
</div>

<style>
  .line {
    font-size: 1.1rem;
  }
  ul {
    list-style: none;
    padding: 0;
  }
  li {
    padding: 0.2rem 0;
  }
  .link {
    border: none;
    background: none;
    padding: 0;
    text-align: left;
    color: var(--warn);
    text-decoration: underline;
    cursor: pointer;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 1rem;
  }
  .warn {
    color: var(--warn);
  }
  .fail {
    color: var(--fail);
  }
</style>
