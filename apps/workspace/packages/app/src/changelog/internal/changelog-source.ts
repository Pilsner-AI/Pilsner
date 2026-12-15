import type { ChangelogRelease } from "./parse-changelog";

// Fork change: Pilsner does not request release information from Paseo.
export type ChangelogState =
  | { status: "ready"; releases: ChangelogRelease[] }
  | { status: "loading" }
  | { status: "error" };

export interface Changelog {
  state: ChangelogState;
  reload: () => void;
}

export function useChangelog(_enabled: boolean): Changelog {
  return { state: { status: "ready", releases: [] }, reload: () => undefined };
}
