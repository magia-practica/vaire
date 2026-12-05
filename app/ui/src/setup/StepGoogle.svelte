<script lang="ts">
  import GoogleGuide from "../lib/GoogleGuide.svelte";
  let { onsignedin }: { onsignedin?: () => void } = $props();
</script>

<h2>Google</h2>
<GoogleGuide {onsignedin} />
