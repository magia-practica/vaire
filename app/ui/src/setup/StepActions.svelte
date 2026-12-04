<script lang="ts">
  import { onMount } from "svelte";
  import { claudeReady, storeApiKey } from "../lib/api";
  import type { SetupData } from "./steps";
  let { d }: { d: SetupData } = $props();
  let ready = $state<boolean | null>(null);
  // The key is read from the field when saved and the field is cleared at once; it is never
  // held in component state.
  let field = $state<HTMLInputElement>();
  let saveMsg = $state("");
  let busy = $state(false);

  onMount(async () => {
    try {
      ready = await claudeReady();
    } catch {
      ready = false;
    }
    if (!ready && d.extraction === "claude") d.extraction = "off";
  });

  async function save() {
    if (!field || !field.value) return;
    busy = true;
    saveMsg = "";
    try {
      const out = await storeApiKey(field.value);
      saveMsg = out.ok ? "Key saved." : out.stderr_line || "The key was not accepted.";
    } catch (e) {
      saveMsg = String(e);
    } finally {
      if (field) field.value = "";
      busy = false;
    }
  }
</script>

<h2>Action items</h2>
{#if ready !== null}
  <p class={ready ? "ok" : "muted"}>
    {ready ? "Claude Code is installed and signed in." : "Claude Code was not found, or is not signed in."}
  </p>
{/if}
<label><input type="radio" bind:group={d.extraction} value="claude" /> Use Claude Code</label>
<label><input type="radio" bind:group={d.extraction} value="api" /> Use an Anthropic API key</label>
{#if d.extraction === "api"}
  <div class="row">
    <input bind:this={field} type="password" autocomplete="off" placeholder="API key" aria-label="Anthropic API key" />
    <button onclick={save} disabled={busy}>Save key</button>
  </div>
  {#if saveMsg}<p class="muted">{saveMsg}</p>{/if}
{/if}
<label><input type="radio" bind:group={d.extraction} value="off" /> Off</label>
