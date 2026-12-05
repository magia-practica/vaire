<script lang="ts">
  import { onMount } from "svelte";
  import { signIn, yogurtInstalled, type CliOutput } from "../lib/api";
  import type { SetupData } from "./steps";
  import SignInLink from "../lib/SignInLink.svelte";
  let { d }: { d: SetupData } = $props();
  let hasYogurt = $state(false);
  let busy = $state(false);
  let msg = $state<CliOutput | null>(null);

  onMount(async () => {
    try {
      hasYogurt = await yogurtInstalled();
    } catch {
      hasYogurt = false;
    }
    if (!hasYogurt) d.yogurt = false;
  });

  async function granola() {
    busy = true;
    try {
      msg = await signIn("granola");
    } catch (e) {
      msg = { ok: false, stdout: "", stderr_line: String(e) };
    } finally {
      busy = false;
    }
  }
</script>

<h2>Sources</h2>
<label><input type="checkbox" bind:checked={d.granola} /> Granola</label>
{#if d.granola}
  <p><button onclick={granola} disabled={busy}>Sign in to Granola</button></p>
  <SignInLink active={busy} />
  {#if msg}<p class={msg.ok ? "ok" : "fail"}>{msg.ok ? "Signed in." : msg.stderr_line || "Sign-in failed."}</p>{/if}
{/if}
<label><input type="checkbox" bind:checked={d.gemini} /> Gemini notes (needs Google)</label>
{#if hasYogurt}
  <label><input type="checkbox" bind:checked={d.yogurt} /> Yogurt</label>
{/if}
<details>
  <summary>Advanced</summary>
  <label>
    <input type="checkbox" bind:checked={d.claudeMeetings} disabled={d.gitKind !== "remote"} /> Claude Meetings
  </label>
  {#if d.gitKind !== "remote"}
    <p class="muted">Needs a notes folder that is a git repository with a remote.</p>
  {/if}
</details>
