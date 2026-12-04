import { noFields, type ConfigFields, type GitKind } from "../lib/api";

export type ExtractionMode = "claude" | "api" | "off";

/** Everything the steps collect. Nothing here is a secret: the API key never lands in it. */
export interface SetupData {
  name: string;
  emails: string[];
  notesPath: string;
  gitKind: GitKind | null;
  calendar: "eventkit" | "google";
  granola: boolean;
  gemini: boolean;
  yogurt: boolean;
  claudeMeetings: boolean;
  extraction: ExtractionMode;
  interval: number;
  autostart: boolean;
}

export const isMac = /Mac/i.test(navigator.platform);

export const newSetupData = (): SetupData => ({
  name: "",
  emails: [""],
  notesPath: "",
  gitKind: null,
  calendar: isMac ? "eventkit" : "google",
  granola: true,
  gemini: false,
  yogurt: false,
  claudeMeetings: false,
  extraction: "claude",
  interval: 60,
  autostart: true,
});

export const STEP_TITLES = [
  "You",
  "Notes folder",
  "Calendar",
  "Sources",
  "Google",
  "Action items",
  "Check",
  "Schedule",
] as const;

export const GOOGLE_STEP = 5;
export const CHECK_STEP = 7;

export const needsGoogle = (d: SetupData) => d.calendar === "google" || d.gemini;

/** The steps the person walks through, in order (Google only when something needs it). */
export const visibleSteps = (d: SetupData): number[] =>
  [1, 2, 3, 4, 5, 6, 7, 8].filter((n) => n !== GOOGLE_STEP || needsGoogle(d));

export const GIT_TEXT: Record<GitKind, string> = {
  remote: "Each sync will also be committed and pushed.",
  local: "Each sync will be committed (no remote to push to).",
  none: "A plain folder: notes are written, nothing is committed.",
};

export const INTERVALS: [number, string][] = [
  [15, "Every 15 minutes"],
  [30, "Every 30 minutes"],
  [60, "Every hour"],
  [120, "Every 2 hours"],
  [240, "Every 4 hours"],
];

/** The step that fixes a failing check, by the check's name (`vaire doctor`). */
export function stepForCheck(name: string): number | null {
  const n = name.toLowerCase();
  if (n === "config" || n.startsWith("notes repo")) return 2;
  if (n === "calendar") return 3;
  if (n.startsWith("granola") || n.startsWith("yogurt") || n.startsWith("claude meetings") || n.startsWith("claude schedule")) return 4;
  if (n.startsWith("google")) return 5;
  if (n === "extraction" || n === "claude" || n.startsWith("anthropic")) return 6;
  return null;
}

/** The config the first six steps describe. Sources that need an unavailable thing stay off. */
export function configFields(d: SetupData): ConfigFields {
  return {
    ...noFields(),
    owner_name: d.name.trim(),
    owner_emails: d.emails.map((e) => e.trim()).filter(Boolean),
    notes_repo_path: d.notesPath.trim(),
    calendar_provider: d.calendar,
    granola: d.granola,
    gemini: d.gemini,
    yogurt: d.yogurt,
    claude_meetings: d.claudeMeetings && d.gitKind === "remote",
    extraction_mode: d.extraction,
  };
}
