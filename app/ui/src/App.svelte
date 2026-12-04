<script lang="ts">
  import Checks from "./windows/Checks.svelte";
  import Status from "./windows/Status.svelte";
  import Setup from "./windows/Setup.svelte";
  import Settings from "./windows/Settings.svelte";
  import "./lib/theme.css";

  // The route is the hash: `#/status`, `#/settings/sources`. The tray changes it on a window
  // that is already open, so it follows `hashchange`.
  const read = () => location.hash.replace(/^#\//, "").split("/")[0] || "status";
  let route = $state(read());
  $effect(() => {
    const on = () => (route = read());
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  });
</script>

<main>
  {#if route === "checks"}
    <Checks />
  {:else if route === "setup"}
    <Setup />
  {:else if route === "status"}
    <Status />
  {:else if route === "settings"}
    <Settings />
  {:else}
    <h1>Vairë</h1>
  {/if}
</main>

<style>
  main {
    padding: 1rem;
  }
</style>
