<script lang="ts">
  import Checks from "./windows/Checks.svelte";
  import Status from "./windows/Status.svelte";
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
  // Settings and setup are filled in by later tasks.
  const titles: Record<string, string> = { settings: "Settings", setup: "Set up Vairë" };
</script>

<main>
  {#if route === "checks"}
    <Checks />
  {:else if route === "status"}
    <Status />
  {:else}
    <h1>{titles[route] ?? "Vairë"}</h1>
  {/if}
</main>

<style>
  main {
    padding: 1rem;
  }
</style>
