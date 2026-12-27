import { chineseReleaseNotes, releaseNotes } from "./notes";
import { parseChangelog, type ChangelogRelease } from "./parse-changelog";

// Fork change: Pilsner does not request release information from Paseo.
export type ChangelogState =
  | { status: "ready"; releases: ChangelogRelease[] }
  | { status: "loading" }
  | { status: "error" };

export interface Changelog {
  state: ChangelogState;
  reload: () => void;
}

const bundled = new Map<string, Changelog>();

export function useChangelog(enabled: boolean, locale = "en"): Changelog {
  if (!enabled) return { state: { status: "loading" }, reload: () => undefined };
  const language = locale === "zh-CN" ? "zh-CN" : "en";
  const cached = bundled.get(language);
  if (cached) return cached;
  const notes = language === "zh-CN" ? chineseReleaseNotes : releaseNotes;
  const result: Changelog = {
    state: { status: "ready", releases: parseChangelog(notes) },
    reload: () => undefined,
  };
  bundled.set(language, result);
  return result;
}
