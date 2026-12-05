<script lang="ts">
  import { onMount } from "svelte";
  import { runChecks, type CheckLine } from "../lib/api";

  let lines = $state<CheckLine[]>([]);
  let busy = $state(false);
  let error = $state("");

  const mark = { ok: "✓", warn: "!", fail: "✕" } as const;

  async function run() {
    busy = true;
    error = "";
    try {
      lines = await runChecks();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  onMount(run);
</script>

<h1>Checks</h1>
{#if error}<p class="fail">{error}</p>{/if}
<ul>
  {#each lines as line}
    <li>
      <span class="mark {line.level}" aria-label={line.level}>{mark[line.level]}</span>
      <span class="name">{line.name}</span>
      <span class="detail">{line.detail}</span>
    </li>
  {/each}
</ul>
<button onclick={run} disabled={busy}>{busy ? "Running…" : "Run again"}</button>

<style>
  ul {
    list-style: none;
    padding: 0;
  }
  li {
    display: grid;
    grid-template-columns: 1.5rem 8rem 1fr;
    gap: 0.5rem;
    padding: 0.3rem 0;
    border-bottom: 1px solid var(--line);
  }
  .name {
    font-weight: 600;
  }
  .detail {
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .ok {
    color: var(--ok);
  }
  .warn {
    color: var(--warn);
  }
  .fail {
    color: var(--fail);
  }
</style>
