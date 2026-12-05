<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import {
    accountFullName,
    installSchedule,
    noFields,
    saveConfig,
    setAutostart,
    syncNow,
  } from "../lib/api";
  import { newSetupData, STEP_TITLES, visibleSteps, CHECK_STEP, type SetupData } from "../setup/steps";
  import StepYou from "../setup/StepYou.svelte";
  import StepNotes from "../setup/StepNotes.svelte";
  import StepCalendar from "../setup/StepCalendar.svelte";
  import StepSources from "../setup/StepSources.svelte";
  import StepGoogle from "../setup/StepGoogle.svelte";
  import StepActions from "../setup/StepActions.svelte";
  import StepCheck from "../setup/StepCheck.svelte";
  import StepSchedule from "../setup/StepSchedule.svelte";

  const d: SetupData = $state(newSetupData());
  let step = $state(1);
  let fails = $state<number | null>(null);
  let busy = $state(false);
  let error = $state("");

  onMount(async () => {
    try {
      const name = await accountFullName();
      if (name && !d.name) d.name = name;
    } catch {
      // The name is only a prefill.
    }
  });

  const steps = $derived(visibleSteps(d));
  const pos = $derived(steps.indexOf(step));
  const hasEmail = $derived(d.emails.some((e) => e.trim()));
  const canNext = $derived(
    step === 1 ? d.name.trim() !== "" && hasEmail
    : step === 2 ? d.notesPath.trim() !== ""
    : step === CHECK_STEP ? fails === 0
    : true,
  );

  const next = () => (step = steps[Math.min(pos + 1, steps.length - 1)]);
  const back = () => (step = steps[Math.max(pos - 1, 0)]);

  async function finish() {
    busy = true;
    error = "";
    try {
      const saved = await saveConfig({ ...noFields(), interval_minutes: d.interval });
      // Saving already rewrote this app's schedule when the interval changed.
      if (!saved.schedule_installed) {
        const out = await installSchedule();
        if (!out.ok) throw new Error(out.stderr_line || "The schedule was not installed.");
      }
      await setAutostart(d.autostart);
      await syncNow();
      await getCurrentWindow().close();
    } catch (e) {
      error = String(e instanceof Error ? e.message : e);
      busy = false;
    }
  }
</script>

<p class="muted">Step {pos + 1} of {steps.length}: {STEP_TITLES[step - 1]}</p>
<div class="body">
  {#if step === 1}<StepYou {d} />
  {:else if step === 2}<StepNotes {d} />
  {:else if step === 3}<StepCalendar {d} />
  {:else if step === 4}<StepSources {d} />
  {:else if step === 5}<StepGoogle />
  {:else if step === 6}<StepActions {d} />
  {:else if step === 7}<StepCheck {d} goto={(n) => (step = steps.includes(n) ? n : 4)} onfails={(n) => (fails = n)} />
  {:else}<StepSchedule {d} />{/if}
</div>
{#if error}<p class="fail">{error}</p>{/if}
<div class="nav">
  <button onclick={back} disabled={pos === 0 || busy}>Back</button>
  {#if step === 8}
    <button onclick={finish} disabled={busy}>{busy ? "Finishing…" : "Finish"}</button>
  {:else}
    <button onclick={next} disabled={!canNext}>Continue</button>
  {/if}
</div>

<style>
  .body { min-height: 16rem; }
  .nav { display: flex; justify-content: space-between; margin-top: 1rem; }
  .body :global(label) { display: block; margin: 0.4rem 0; }
  .body :global(.row) { display: flex; gap: 0.5rem; margin: 0.3rem 0; }
  .body :global(.row input) { flex: 1; }
  .body :global(input:not([type="checkbox"]):not([type="radio"])) { font: inherit; padding: 0.3rem; }
  .body :global(.ok) { color: var(--ok); }
  .body :global(.fail), .fail { color: var(--fail); }
  .body :global(.muted) { color: var(--muted); }
</style>
