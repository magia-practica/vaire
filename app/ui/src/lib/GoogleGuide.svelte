<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { installGoogleClient, signIn, type CliOutput } from "./api";
  import SignInLink from "./SignInLink.svelte";

  let { onsignedin }: { onsignedin?: () => void } = $props();

  let busy = $state(false);
  let clientMsg = $state<CliOutput | null>(null);
  let signInMsg = $state<CliOutput | null>(null);

  function line(r: CliOutput, okText: string): string {
    return r.ok ? okText : r.stderr_line || "Failed.";
  }

  async function chooseFile() {
    busy = true;
    try {
      const picked = await open({
        multiple: false,
        directory: false,
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
      if (typeof picked === "string") {
        // Saving the client also signs in with it.
        clientMsg = await installGoogleClient(picked);
        if (clientMsg.ok) onsignedin?.();
      }
    } catch (e) {
      clientMsg = { ok: false, stdout: "", stderr_line: String(e) };
    } finally {
      busy = false;
    }
  }

  async function doSignIn() {
    busy = true;
    try {
      signInMsg = await signIn("google");
      if (signInMsg.ok) onsignedin?.();
    } catch (e) {
      signInMsg = { ok: false, stdout: "", stderr_line: String(e) };
    } finally {
      busy = false;
    }
  }

  const link = (url: string) => (ev: Event) => {
    ev.preventDefault();
    void openUrl(url);
  };
</script>

<section class="guide">
  <p class="muted">
    Vairë reads your Google Drive and Calendar (read-only). Google requires each person to create their own
    free client for that. It takes about five minutes.
  </p>
  <ol>
    <li>
      <a href="https://console.cloud.google.com/projectcreate" onclick={link("https://console.cloud.google.com/projectcreate")}>Create a Google Cloud project</a>
      (any name).
    </li>
    <li>
      Enable
      <a href="https://console.cloud.google.com/apis/library/drive.googleapis.com" onclick={link("https://console.cloud.google.com/apis/library/drive.googleapis.com")}>Google Drive API</a>
      and
      <a href="https://console.cloud.google.com/apis/library/calendar-json.googleapis.com" onclick={link("https://console.cloud.google.com/apis/library/calendar-json.googleapis.com")}>Google Calendar API</a>.
    </li>
    <li>
      Set up the OAuth consent screen with user type External, and add your own Google account as a test user.
    </li>
    <li>
      Under Audience, choose <strong>Publish app</strong>. While an app is in Testing, Google expires its
      sign-in after 7 days. Published, it stays signed in. You are the only user, so no Google review is needed.
    </li>
    <li>
      On the
      <a href="https://console.cloud.google.com/apis/credentials" onclick={link("https://console.cloud.google.com/apis/credentials")}>Credentials page</a>,
      create an OAuth client ID of type <strong>Desktop app</strong> and download its JSON file.
    </li>
    <li>
      <button onclick={chooseFile} disabled={busy}>Choose the downloaded file…</button>
      {#if clientMsg}
        <span class:err={!clientMsg.ok} role="status">{line(clientMsg, "Client saved and signed in.")}</span>
      {/if}
      <SignInLink active={busy} />
    </li>
    <li>
      <button onclick={doSignIn} disabled={busy}>{clientMsg?.ok ? "Sign in again" : "Sign in with Google"}</button>
      {#if signInMsg}
        <span class:err={!signInMsg.ok} role="status">{line(signInMsg, "Signed in to Google.")}</span>
      {/if}
      <p class="muted">
        Google will show an "unverified app" screen, because the app is yours alone. Choose Advanced, then Go to
        (your app name). You only do this once.
      </p>
    </li>
  </ol>
</section>

<style>
  .guide ol { padding-left: 1.4em; }
  li { margin: 0.6em 0; }
  .muted { color: var(--muted); }
  .err { color: var(--fail); }
  span[role="status"] { margin-left: 0.5em; }
</style>
