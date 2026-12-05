<script lang="ts">
  import { onMount } from "svelte";
  import { runChecks, writeNewConfig, type CheckLine } from "../lib/api";
  import { configFields, stepForCheck, type SetupData } from "./steps";
  let { d, goto, onfails }: { d: SetupData; goto: (n: number) => void; onfails: (fails: number | null) => void } = $props();
  let lines = $state<CheckLine[]>([]);
  let busy = $state(false);
  let error = $state("");
  const mark = { ok: "✓", warn: "!", fail: "✕" } as const;

  async function run() {
    busy = true;
    error = "";
    onfails(null);
    try {
      await writeNewConfig(configFields(d));
      lines = await runChecks();
      onfails(lines.filter((l) => l.level === "fail").length);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
  onMount(run);
</script>

<h2>Check</h2>
{#if error}<p class="fail">{error}</p>{/if}
<ul>
  {#each lines as line}
    {@const step = line.level === "fail" ? stepForCheck(line.name) : null}
    <li>
      <span class="mark {line.level}" aria-label={line.level}>{mark[line.level]}</span>
      <span class="name">{line.name}</span>
      <span class="detail">{line.detail}</span>
      {#if step}<button class="fix" onclick={() => goto(step)}>Fix</button>{/if}
    </li>
  {/each}
</ul>
<button onclick={run} disabled={busy}>{busy ? "Checking…" : "Check again"}</button>

<style>
  ul { list-style: none; padding: 0; }
  li { display: grid; grid-template-columns: 1.5rem 8rem 1fr auto; gap: 0.5rem; padding: 0.3rem 0; border-bottom: 1px solid var(--line); }
  .name { font-weight: 600; }
  .detail { color: var(--muted); overflow-wrap: anywhere; }
  .ok { color: var(--ok); } .warn { color: var(--warn); } .fail { color: var(--fail); }
</style>
