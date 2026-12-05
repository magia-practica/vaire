// Mirrors the Rust structs in app/src (field names as serialized, snake_case).
import { invoke } from "@tauri-apps/api/core";

export type Level = "ok" | "warn" | "fail";
/** `vaire::doctor::Check` as `vaire doctor --json` prints it. */
export interface CheckLine {
  level: Level;
  name: string;
  detail: string;
}

export type Outcome = "ok" | "degraded" | "failed" | "skipped_locked";
export interface LastRun {
  started_at: string;
  finished_at: string;
  outcome: Outcome;
  written: number;
  moved: number;
  unchanged: number;
  skipped_final: number;
  skipped_live_edit: number;
  errors: number;
  warnings: number;
  per_source: Record<string, string>;
  conditions: string[];
}

export interface InstalledSchedule {
  program: string;
  interval_minutes: number | null;
}

/** `commands::StatusView`: `vaire status --json` plus `schedule_state`. */
export interface StatusReport {
  app_version: string;
  config_path: string | null;
  config_ok: boolean;
  config_error: string | null;
  notes_path: string | null;
  last_run: LastRun | null;
  running_since: string | null;
  schedule: InstalledSchedule | null;
  /** `menu::ScheduleState`: what the schedule runs compared with this app's copy. */
  schedule_state: ScheduleState;
}

export type ScheduleState = "unknown" | "not_installed" | "other_copy" | "this_copy";

/** `menu::MenuModel`: the tray's lines. */
export interface MenuModel {
  icon: "Normal" | "Syncing" | "Warning";
  status_line: string;
  condition_lines: [string, string][];
  sync_enabled: boolean;
  sync_label: string;
}

/** `config_edit::ConfigFields`: null means "leave as it is". */
export interface ConfigFields {
  owner_name: string | null;
  owner_emails: string[] | null;
  owner_display_name: string | null;
  notes_repo_path: string | null;
  timezone: string | null;
  calendar_provider: string | null;
  granola: boolean | null;
  gemini: boolean | null;
  yogurt: boolean | null;
  claude_meetings: boolean | null;
  extraction_mode: string | null;
  google_client_file: string | null;
  interval_minutes: number | null;
}

/** `cli::CliOutput` */
export interface CliOutput {
  ok: boolean;
  stdout: string;
  stderr_line: string;
}

export type WindowLabel = "setup" | "settings" | "checks" | "status";
export type Service = "granola" | "google" | "calendar";
export type GitKind = "remote" | "local" | "none";

// Every command rejects with one line of text.
export const getStatus = () => invoke<StatusReport>("get_status");
export const getMenu = () => invoke<MenuModel>("get_menu");
export const runChecks = () => invoke<CheckLine[]>("run_checks");
export const syncNow = () => invoke<"started" | "already_running">("sync_now");
export const openWindow = (label: WindowLabel, section?: string) =>
  invoke<void>("open_window", { label, section: section ?? null });
export const readConfig = () => invoke<ConfigFields | null>("read_config");
/** `commands::SaveOutcome` */
export interface SaveOutcome {
  /** Set when the saved interval was not applied to the schedule. */
  note: string | null;
  /** The schedule was rewritten with the new interval. */
  schedule_installed: boolean;
}
export const saveConfig = (fields: ConfigFields) => invoke<SaveOutcome>("save_config", { fields });
export const signIn = (service: Service) => invoke<CliOutput>("sign_in", { service });
/** The event `sign_in` and `install_google_client` send with the sign-in link the program printed. */
export const SIGN_IN_URL_EVENT = "sign-in-url";
export const installGoogleClient = (path: string) => invoke<CliOutput>("install_google_client", { path });
/** The key goes straight to `vaire auth anthropic`; never keep it after the call. */
export const storeApiKey = (key: string) => invoke<CliOutput>("store_api_key", { key });
export const claudeReady = () => invoke<boolean>("claude_ready");
export const yogurtInstalled = () => invoke<boolean>("yogurt_installed");
export const gitKind = (path: string) => invoke<GitKind>("git_kind", { path });
export const installSchedule = () => invoke<CliOutput>("install_schedule");
export const removeSchedule = () => invoke<CliOutput>("remove_schedule");
export const setAutostart = (on: boolean) => invoke<void>("set_autostart", { on });
export const adoptSchedule = () => invoke<CliOutput>("adopt_schedule");
/** `program` is the scheduled program the prompt showed. */
export const declineSchedulePrompt = (program: string) => invoke<void>("decline_schedule_prompt", { program });
export const openNotes = () => invoke<void>("open_notes");
export const openConfigFile = () => invoke<void>("open_config_file");
export const openLogsFolder = () => invoke<void>("open_logs_folder");
export const appVersion = () => invoke<string>("app_version");
export const autostartEnabled = () => invoke<boolean>("autostart_enabled");
export const accountFullName = () => invoke<string | null>("account_full_name");
/** Writes the first-run config (template + these fields + the system time zone). */
export const writeNewConfig = (fields: ConfigFields) => invoke<void>("write_new_config", { fields });

/** A `ConfigFields` that changes nothing. */
export const noFields = (): ConfigFields => ({
  owner_name: null,
  owner_emails: null,
  owner_display_name: null,
  notes_repo_path: null,
  timezone: null,
  calendar_provider: null,
  granola: null,
  gemini: null,
  yogurt: null,
  claude_meetings: null,
  extraction_mode: null,
  google_client_file: null,
  interval_minutes: null,
});
