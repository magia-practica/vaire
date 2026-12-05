<script lang="ts">
  import type { SetupData } from "./steps";
  let { d }: { d: SetupData } = $props();
</script>

<h2>You</h2>
<label>Your name <input bind:value={d.name} autocomplete="name" /></label>
<p class="muted">The email addresses people invite you on (at least one).</p>
{#each d.emails as _, i}
  <div class="row">
    <input type="email" bind:value={d.emails[i]} placeholder="you@example.com" aria-label="Email address {i + 1}" />
    {#if d.emails.length > 1}
      <button onclick={() => d.emails.splice(i, 1)} aria-label="Remove email address {i + 1}">Remove</button>
    {/if}
  </div>
{/each}
<button onclick={() => d.emails.push("")}>Add another email</button>
