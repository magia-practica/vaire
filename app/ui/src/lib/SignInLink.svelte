<script lang="ts">
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { SIGN_IN_URL_EVENT } from "./api";

  // `active` while this window's sign-in is running; the link is only shown then.
  let { active }: { active: boolean } = $props();
  let url = $state("");

  // A new sign-in starts without the last one's link.
  $effect(() => {
    void active;
    url = "";
  });

  onMount(() => {
    const stop = listen<string>(SIGN_IN_URL_EVENT, (e) => {
      if (active && e.payload.startsWith("https://")) url = e.payload;
    });
    return () => void stop.then((f) => f());
  });

  function go(ev: Event) {
    ev.preventDefault();
    void openUrl(url);
  }
</script>

{#if active && url}
  <p class="muted">Browser did not open? <a href={url} onclick={go}>Open the sign-in page</a></p>
{/if}

<style>
  .muted { color: var(--muted); }
</style>
