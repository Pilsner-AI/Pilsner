import { releaseNotes } from "./notes";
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

let bundled: Changelog | undefined;

export function useChangelog(enabled: boolean): Changelog {
  if (!enabled) return { state: { status: "loading" }, reload: () => undefined };
  return (bundled ??= {
    state: { status: "ready", releases: parseChangelog(releaseNotes) },
    reload: () => undefined,
  });
}
