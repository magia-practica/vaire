<script lang="ts">
  import { INTERVALS, type SetupData } from "./steps";
  let { d }: { d: SetupData } = $props();
</script>

<h2>Schedule</h2>
<label>
  Sync
  <select bind:value={d.interval}>
    {#each INTERVALS as [minutes, label]}<option value={minutes}>{label}</option>{/each}
  </select>
</label>
<label><input type="checkbox" bind:checked={d.autostart} /> Start Vairë menu at login</label>
