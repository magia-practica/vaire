<script lang="ts">
  import { onMount, tick } from "svelte";
  import { ask, open } from "@tauri-apps/plugin-dialog";
  import {
    adoptSchedule,
    appVersion,
    autostartEnabled,
    claudeReady,
    getStatus,
    gitKind,
    installSchedule,
    noFields,
    openConfigFile,
    openLogsFolder,
    readConfig,
    removeSchedule,
    saveConfig,
    setAutostart,
    signIn,
    storeApiKey,
    yogurtInstalled,
    type CliOutput,
    type ConfigFields,
    type GitKind,
    type Service,
    type StatusReport,
  } from "../lib/api";
  import GoogleGuide from "../lib/GoogleGuide.svelte";
  import SignInLink from "../lib/SignInLink.svelte";
  import { GIT_TEXT, INTERVALS, isMac } from "../setup/steps";

  // The section ids `menu::SECTIONS` allows, in page order.
  const SECTIONS = ["you", "notes", "calendar", "sources", "google", "actions", "schedule", "advanced"] as const;
  type Section = (typeof SECTIONS)[number];

  let loaded = $state(false);
  // Set when the config could not be read: the form is not shown, so Save cannot overwrite it.
  let loadError = $state("");
  // The values as loaded; Save sends these with the person's edits on top, so everything the
  // form does not edit (time zone, display name, Google client file) passes through unchanged.
  let base: ConfigFields | null = null;
  let status = $state<StatusReport | null>(null);
  let version = $state("");
  let hasYogurt = $state(false);
  let claudeOk = $state<boolean | null>(null);

  // The form: one field per `ConfigFields` value this window edits.
  let name = $state("");
  let emails = $state<string[]>([""]);
  let notesPath = $state("");
  let git = $state<GitKind | null>(null);
  let calendar = $state("");
  let granola = $state(false);
  let gemini = $state(false);
  let yogurt = $state(false);
  let claudeMeetings = $state(false);
  let extraction = $state("off");
  let interval = $state(60);
  let autostart = $state(false);

  let saving = $state(false);
  let saved = $state(false);
  let error = $state("");
  let notice = $state<Record<string, string>>({});
  let apiKeyField = $state<HTMLInputElement>();
  let signingIn = $state<Service | null>(null);

  const sectionFromHash = (): Section | null => {
    const s = location.hash.replace(/^#\//, "").split("/")[1];
    return (SECTIONS as readonly string[]).includes(s) ? (s as Section) : null;
  };
  async function scrollToSection() {
    const s = sectionFromHash();
    if (!s) return;
    await tick();
    document.getElementById(`sec-${s}`)?.scrollIntoView({ block: "start" });
  }

  async function refreshStatus() {
    try {
      status = await getStatus();
    } catch {
      // The status is only shown; a failure leaves the lines empty.
    }
  }

  async function load() {
    loaded = false;
    loadError = "";
    base = null;
    {
      try {
        const c = await readConfig();
        if (!c) {
          loadError = "Vairë could not find your config file.";
        } else {
          base = c;
          name = c.owner_name ?? "";
          emails = c.owner_emails?.length ? [...c.owner_emails] : [""];
          notesPath = c.notes_repo_path ?? "";
          calendar = c.calendar_provider ?? calendar;
          granola = !!c.granola;
          gemini = !!c.gemini;
          yogurt = !!c.yogurt;
          claudeMeetings = !!c.claude_meetings;
          extraction = c.extraction_mode ?? "off";
          interval = c.interval_minutes ?? 60;
        }
      } catch (e) {
        loadError = String(e);
      }
      await Promise.all([
        refreshStatus(),
        appVersion().then((v) => (version = v)).catch(() => {}),
        autostartEnabled().then((v) => (autostart = v)).catch(() => {}),
        yogurtInstalled().then((v) => (hasYogurt = v)).catch(() => {}),
        claudeReady().then((v) => (claudeOk = v)).catch(() => (claudeOk = false)),
        notesPath ? lookAtNotes() : Promise.resolve(),
      ]);
      loaded = true;
      scrollToSection();
    }
  }

  onMount(() => {
    load();
    window.addEventListener("hashchange", scrollToSection);
    return () => window.removeEventListener("hashchange", scrollToSection);
  });

  async function lookAtNotes() {
    git = null;
    if (!notesPath.trim()) return;
    try {
      git = await gitKind(notesPath.trim());
    } catch {
      git = null;
    }
  }

  async function chooseNotes() {
    try {
      const picked = await open({ directory: true, multiple: false });
      if (typeof picked === "string") {
        notesPath = picked;
        await lookAtNotes();
      }
    } catch (e) {
      error = String(e);
    }
  }

  const fields = (): ConfigFields => ({
    ...(base ?? noFields()),
    owner_name: name.trim(),
    owner_emails: emails.map((e) => e.trim()).filter(Boolean),
    notes_repo_path: notesPath.trim(),
    calendar_provider: calendar,
    granola,
    gemini,
    yogurt,
    claude_meetings: claudeMeetings,
    extraction_mode: extraction,
    interval_minutes: interval,
  });

  async function save() {
    saving = true;
    saved = false;
    error = "";
    try {
      const { note } = await saveConfig(fields());
      saved = true;
      notice = { ...notice, interval: note ?? "" };
      await refreshStatus();
    } catch (e) {
      // The config error (or the "Saved, but the schedule was not updated" line) as written.
      error = String(e);
    } finally {
      saving = false;
    }
  }

  async function reauth(service: Service) {
    notice = { ...notice, [service]: "Waiting for sign-in…" };
    signingIn = service;
    try {
      const out = await signIn(service);
      notice = { ...notice, [service]: out.ok ? "Signed in." : out.stderr_line || "Sign-in failed." };
    } catch (e) {
      notice = { ...notice, [service]: String(e) };
    } finally {
      signingIn = null;
    }
  }

  async function saveKey() {
    // Read from the field and cleared at once; never kept in state.
    if (!apiKeyField || !apiKeyField.value) return;
    notice = { ...notice, key: "" };
    try {
      const out = await storeApiKey(apiKeyField.value);
      notice = { ...notice, key: out.ok ? "Key saved." : out.stderr_line || "The key was not accepted." };
    } catch (e) {
      notice = { ...notice, key: String(e) };
    } finally {
      if (apiKeyField) apiKeyField.value = "";
    }
  }

  async function toggleAutostart() {
    try {
      await setAutostart(autostart);
      notice = { ...notice, autostart: "" };
    } catch (e) {
      autostart = !autostart;
      notice = { ...notice, autostart: String(e) };
    }
  }

  async function stopSyncing() {
    const yes = await ask("Vairë will stop writing notes until you turn the schedule back on.", {
      title: "Stop syncing and remove the schedule",
      kind: "warning",
      okLabel: "Stop syncing",
      cancelLabel: "Cancel",
    });
    if (!yes) return;
    try {
      const out = await removeSchedule();
      autostart = await autostartEnabled().catch(() => autostart);
      notice = { ...notice, remove: out.ok ? "The schedule is removed." : out.stderr_line || "It was not removed." };
      await refreshStatus();
    } catch (e) {
      notice = { ...notice, remove: String(e) };
    }
  }

  /** Turn on syncing (install) or Use this app's copy (adopt), then read the schedule again. */
  async function scheduleAction(f: () => Promise<CliOutput>, okText: string) {
    notice = { ...notice, schedule: "" };
    try {
      const out = await f();
      if (out.ok && autostart) await setAutostart(true);
      notice = { ...notice, schedule: out.ok ? okText : out.stderr_line || "The schedule was not changed." };
    } catch (e) {
      notice = { ...notice, schedule: String(e) };
    }
    await refreshStatus();
  }

  async function run(key: string, f: () => Promise<void>) {
    try {
      await f();
      notice = { ...notice, [key]: "" };
    } catch (e) {
      notice = { ...notice, [key]: String(e) };
    }
  }

  /** `ok`, `no notes`, `unavailable`, `not installed`, or `not synced yet`. */
  function sourceStatus(key: string): string {
    const v = status?.last_run?.per_source[key];
    return v ? v.replace(/_/g, " ") : "not synced yet";
  }

  const SOURCES = $derived(
    [
      { key: "granola", label: "Granola", on: granola, signIn: "granola" as Service },
      { key: "gemini", label: "Gemini notes", on: gemini, signIn: "google" as Service },
      { key: "yogurt", label: "Yogurt", on: yogurt, signIn: null },
      { key: "claude_meetings", label: "Claude Meetings", on: claudeMeetings, signIn: null },
    ].filter((s) => s.on),
  );

  const fmt = (iso: string) => new Date(iso).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
  const lastRun = $derived(status?.last_run ? fmt(status.last_run.finished_at) : "not synced yet");
  // The next run is the last finished run plus the interval; the schedule may start it a little
  // later or earlier, so it is labelled "about".
  const nextRun = $derived.by(() => {
    const finished = status?.last_run?.finished_at;
    const minutes = status?.schedule?.interval_minutes ?? interval;
    if (!finished || !status?.schedule) return null;
    return fmt(new Date(new Date(finished).getTime() + minutes * 60_000).toISOString());
  });
</script>

{#if !loaded}
  <p class="muted">Loading…</p>
{:else if loadError}
  <h1>Settings</h1>
  <p class="fail">{loadError}</p>
  <p>
    <button onclick={() => run("config", openConfigFile)}>Open config file</button>
    <button onclick={load}>Retry</button>
  </p>
  {#if notice.config}<p class="fail">{notice.config}</p>{/if}
{:else}
  <h1>Settings</h1>

  <section id="sec-you">
    <h2>You</h2>
    <label>Your name <input bind:value={name} autocomplete="name" /></label>
    <p class="muted">The email addresses people invite you on.</p>
    {#each emails as _, i}
      <div class="row">
        <input type="email" bind:value={emails[i]} placeholder="you@example.com" aria-label="Email address {i + 1}" />
        {#if emails.length > 1}
          <button onclick={() => emails.splice(i, 1)} aria-label="Remove email address {i + 1}">Remove</button>
        {/if}
      </div>
    {/each}
    <button onclick={() => emails.push("")}>Add another email</button>
  </section>

  <section id="sec-notes">
    <h2>Notes folder</h2>
    <div class="row">
      <input bind:value={notesPath} onchange={lookAtNotes} aria-label="Notes folder" />
      <button onclick={chooseNotes}>Choose…</button>
    </div>
    {#if git}<p>{GIT_TEXT[git]}</p>{/if}
  </section>

  <section id="sec-calendar">
    <h2>Calendar</h2>
    {#if isMac}
      <label><input type="radio" bind:group={calendar} value="eventkit" /> Calendar app (this Mac)</label>
    {/if}
    <label><input type="radio" bind:group={calendar} value="google" /> Google Calendar</label>
    {#if calendar === "eventkit"}
      <p>
        <button onclick={() => reauth("calendar")}>Allow calendar access</button>
        {#if notice.calendar}<span class="muted">{notice.calendar}</span>{/if}
      </p>
    {/if}
  </section>

  <section id="sec-sources">
    <h2>Sources and sign-ins</h2>
    <label><input type="checkbox" bind:checked={granola} /> Granola</label>
    <label><input type="checkbox" bind:checked={gemini} /> Gemini notes (needs Google)</label>
    {#if hasYogurt || yogurt}
      <label><input type="checkbox" bind:checked={yogurt} /> Yogurt</label>
    {/if}
    <label>
      <input type="checkbox" bind:checked={claudeMeetings} disabled={git !== "remote" && !claudeMeetings} /> Claude Meetings
    </label>
    {#if git !== "remote"}
      <p class="muted">Claude Meetings needs a notes folder that is a git repository with a remote.</p>
    {/if}
    {#if SOURCES.length}
      <ul class="plain">
        {#each SOURCES as s}
          <li>
            <span class="name">{s.label}</span>
            <span class="muted">{sourceStatus(s.key)}</span>
            {#if s.signIn}
              <button onclick={() => reauth(s.signIn)}>Sign in again</button>
              {#if notice[s.signIn]}<span class="muted">{notice[s.signIn]}</span>{/if}
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if calendar === "google" && !gemini}
      <p>
        <button onclick={() => reauth("google")}>Sign in to Google again</button>
        {#if notice.google}<span class="muted">{notice.google}</span>{/if}
      </p>
    {/if}
    <SignInLink active={signingIn === "granola" || signingIn === "google"} />
  </section>

  <section id="sec-google">
    <h2>Google client</h2>
    <GoogleGuide onsignedin={refreshStatus} />
  </section>

  <section id="sec-actions">
    <h2>Action items</h2>
    {#if claudeOk !== null}
      <p class={claudeOk ? "ok" : "muted"}>
        {claudeOk ? "Claude Code is installed." : "Claude Code was not found."}
      </p>
    {/if}
    <label><input type="radio" bind:group={extraction} value="claude" /> Use Claude Code</label>
    <label><input type="radio" bind:group={extraction} value="api" /> Use an Anthropic API key</label>
    {#if extraction === "api"}
      <div class="row">
        <input bind:this={apiKeyField} type="password" autocomplete="off" placeholder="API key" aria-label="Anthropic API key" />
        <button onclick={saveKey}>Save key</button>
      </div>
      {#if notice.key}<p class="muted">{notice.key}</p>{/if}
    {/if}
    <label><input type="radio" bind:group={extraction} value="off" /> Off</label>
  </section>

  <section id="sec-schedule">
    <h2>Schedule</h2>
    <label>
      Sync
      <select bind:value={interval}>
        {#each INTERVALS as [minutes, label]}<option value={minutes}>{label}</option>{/each}
      </select>
    </label>
    {#if status?.schedule_state === "not_installed"}
      <p>
        Not installed
        <button onclick={() => scheduleAction(installSchedule, "Syncing is on.")}>Turn on syncing</button>
      </p>
    {:else if status?.schedule_state === "other_copy"}
      <p>
        Runs another copy ({status.schedule?.program})
        <button onclick={() => scheduleAction(adoptSchedule, "Now using this app's copy.")}>Use this app's copy</button>
      </p>
    {:else if status?.schedule_state === "this_copy"}
      <p>This app's copy</p>
    {/if}
    {#if notice.schedule}<p class="muted">{notice.schedule}</p>{/if}
    <label><input type="checkbox" bind:checked={autostart} onchange={toggleAutostart} /> Start Vairë menu at login</label>
    {#if notice.interval}<p class="muted">{notice.interval}</p>{/if}
    {#if notice.autostart}<p class="fail">{notice.autostart}</p>{/if}
    <p>Last run: {lastRun}</p>
    {#if nextRun}<p>Next run: about {nextRun}</p>{/if}
    <p><button class="danger" onclick={stopSyncing}>Stop syncing and remove the schedule</button></p>
    {#if notice.remove}<p class="muted">{notice.remove}</p>{/if}
  </section>

  <section id="sec-advanced">
    <h2>Advanced</h2>
    <p>
      <button onclick={() => run("config", openConfigFile)}>Open config file</button>
      <button onclick={() => run("logs", openLogsFolder)}>Open logs folder</button>
    </p>
    {#if notice.config}<p class="fail">{notice.config}</p>{/if}
    {#if notice.logs}<p class="fail">{notice.logs}</p>{/if}
    <p class="muted">Vairë {version}</p>
  </section>

  <footer>
    {#if error}<p class="fail">{error}</p>{/if}
    {#if saved && !error}<p class="ok">Saved.</p>{/if}
    <button onclick={save} disabled={saving}>{saving ? "Saving…" : "Save"}</button>
  </footer>
{/if}

<style>
  section { margin-bottom: 1.5rem; }
  label { display: block; margin: 0.4rem 0; }
  .row { display: flex; gap: 0.5rem; margin: 0.3rem 0; }
  .row input { flex: 1; }
  input:not([type="checkbox"]):not([type="radio"]) { font: inherit; padding: 0.3rem; }
  .plain { list-style: none; padding: 0; }
  .plain li { display: flex; gap: 0.6rem; align-items: center; padding: 0.25rem 0; border-bottom: 1px solid var(--line); }
  .name { font-weight: 600; min-width: 8rem; }
  .muted { color: var(--muted); }
  .ok { color: var(--ok); }
  .fail { color: var(--fail); overflow-wrap: anywhere; }
  .danger { color: var(--fail); }
  footer { position: sticky; bottom: 0; background: var(--bg); padding: 0.6rem 0; border-top: 1px solid var(--line); }
</style>
