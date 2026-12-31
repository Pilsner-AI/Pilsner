// @vitest-environment jsdom
import Folder from "lucide-react-native/icons/folder";
import FolderGit2 from "lucide-react-native/icons/folder-git-2";
import Network from "lucide-react-native/icons/network";
import Smartphone from "lucide-react-native/icons/smartphone";
import SquareTerminal from "lucide-react-native/icons/square-terminal";
import { expect, it } from "vitest";

import * as glyphs from "./connection-glyphs.store";

it("renders the existing neutral glyphs with caller sizing and decorative accessibility", () => {
  const input = { size: 19, color: "#123456" };
  const expected = { ...input, accessible: false };
  for (const name of ["CodebergIcon", "ForgejoIcon", "GitHubIcon", "GitLabIcon", "GiteaIcon"] as const) {
    expect(glyphs[name](input)).toMatchObject({ type: FolderGit2, props: expected });
  }
  for (const name of ["AppleIcon", "GooglePlayIcon"] as const) {
    expect(glyphs[name](input)).toMatchObject({ type: Smartphone, props: expected });
  }
  expect(glyphs.TailscaleIcon(input)).toMatchObject({ type: Network, props: expected });
});

it("does not paint a host-supplied editor image in the store client", () => {
  const supplied = "data:image/svg+xml;base64,PHN2Zy8+";
  const icon = glyphs.EditorTargetIcon({ icon: { kind: "image", dataUrl: supplied } });
  expect(icon).toMatchObject({ type: SquareTerminal, props: { accessible: false } });
  expect(icon.props).not.toHaveProperty("source");
  expect(glyphs.EditorTargetIcon({ icon: { kind: "symbol", name: "folder" } }).type).toBe(Folder);
});
