<script lang="ts">
  import { signIn, type CliOutput } from "../lib/api";
  import { isMac, type SetupData } from "./steps";
  let { d }: { d: SetupData } = $props();
  let busy = $state(false);
  let msg = $state<CliOutput | null>(null);

  async function allow() {
    busy = true;
    try {
      msg = await signIn("calendar");
    } catch (e) {
      msg = { ok: false, stdout: "", stderr_line: String(e) };
    } finally {
      busy = false;
    }
  }
</script>

<h2>Calendar</h2>
{#if isMac}
  <label><input type="radio" bind:group={d.calendar} value="eventkit" /> Calendar app (this Mac)</label>
{/if}
<label><input type="radio" bind:group={d.calendar} value="google" /> Google Calendar</label>
{#if d.calendar === "eventkit"}
  <p><button onclick={allow} disabled={busy}>Allow calendar access</button></p>
  {#if msg}<p class={msg.ok ? "ok" : "fail"}>{msg.ok ? "Calendar access allowed." : msg.stderr_line || "Not allowed."}</p>{/if}
{:else}
  <p class="muted">You will sign in with Google on the Google step.</p>
{/if}
