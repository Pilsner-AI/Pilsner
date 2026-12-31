import { spawnSync } from "node:child_process";
import { describe, expect, it } from "vitest";
import { prepareTerminalPath } from "./terminal-path";

describe("terminal path quoting", () => {
  it("passes POSIX path punctuation through a shell as one literal argument", () => {
    const path = "/tmp/My File's \"$HOME\" & [notes]; \\\\draft.png";
    const quoted = prepareTerminalPath(path);
    expect(quoted).not.toBeNull();
    const result = spawnSync("/bin/bash", ["--noprofile", "--norc", "-c", "printf '%s' " + quoted], {
      encoding: "utf8",
    });
    expect(result.error).toBeUndefined();
    expect(result.status).toBe(0);
    expect(result.stdout).toBe(path);
  });

  it("prepares ordinary Windows paths and spaces", () => {
    expect(prepareTerminalPath("C:\\Users\\me\\photo.png")).toBe("C:\\Users\\me\\photo.png");
    expect(prepareTerminalPath("C:\\Users\\me\\photo one.png")).toBe(
      '"C:\\Users\\me\\photo one.png"',
    );
    expect(prepareTerminalPath("\\\\server\\share\\photo one.png")).toBe(
      '"\\\\server\\share\\photo one.png"',
    );
  });

  it("refuses control characters and Windows expansions without altering the path", () => {
    expect(prepareTerminalPath("/tmp/draft\nnotes.txt")).toBeNull();
    expect(prepareTerminalPath("/tmp/invalid\u001b.txt")).toBeNull();
    expect(prepareTerminalPath("C:\\Users\\me\\%USERPROFILE%.png")).toBeNull();
    expect(prepareTerminalPath("C:\\Users\\me\\report&notes.png")).toBeNull();
  });
});
