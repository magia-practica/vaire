<script lang="ts">
  // Placeholder routes: Task 11 (status, settings) and Task 14 (checks) fill these in.
  const route = location.hash.replace(/^#\//, "").split("/")[0] || "status";
  const titles: Record<string, string> = { status: "Status", settings: "Settings", checks: "Checks" };
</script>

<main>
  <h1>{titles[route] ?? "Vairë"}</h1>
</main>

<style>
  main {
    font-family: system-ui, sans-serif;
    padding: 1rem;
  }
</style>
