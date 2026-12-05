<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { gitKind, type GitKind } from "../lib/api";
  import { GIT_TEXT, type SetupData } from "./steps";
  let { d }: { d: SetupData } = $props();
  let error = $state("");

  async function look() {
    d.gitKind = null;
    if (!d.notesPath.trim()) return;
    try {
      d.gitKind = (await gitKind(d.notesPath.trim())) as GitKind;
      error = "";
    } catch (e) {
      error = String(e);
    }
  }

  async function choose() {
    try {
      const picked = await open({ directory: true, multiple: false });
      if (typeof picked === "string") {
        d.notesPath = picked;
        await look();
      }
    } catch (e) {
      error = String(e);
    }
  }
</script>

<h2>Notes folder</h2>
<p class="muted">Vairë writes one markdown file per meeting here.</p>
<div class="row">
  <input bind:value={d.notesPath} onchange={look} placeholder="Folder for your notes" aria-label="Notes folder" />
  <button onclick={choose}>Choose…</button>
</div>
{#if error}<p class="fail">{error}</p>{/if}
{#if d.gitKind}<p>{GIT_TEXT[d.gitKind]}</p>{/if}
