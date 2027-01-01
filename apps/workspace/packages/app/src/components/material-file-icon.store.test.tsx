import File from "lucide-react-native/icons/file";
import FileCode from "lucide-react-native/icons/file-code";
import FileImage from "lucide-react-native/icons/file-image";
import FileText from "lucide-react-native/icons/file-text";
import { expect, test, vi } from "vitest";
import { MaterialFileIcon } from "./material-file-icon.store";

vi.mock("react-native-unistyles", () => ({
  useUnistyles: () => ({ theme: { colors: { foregroundMuted: "#797979" } } }),
}));

test.each([
  ["photo.JPG", FileImage],
  ["README.md", FileText],
  ["src/App.swift", FileCode],
  ["config.yaml", FileCode],
  ["release.bin", File],
  ["no-extension", File],
] as const)("uses the neutral file glyph for %s", (fileName, expected) => {
  const glyph = MaterialFileIcon({ fileName, size: 22 });
  expect(glyph.type).toBe(expected);
  expect(glyph.props).toMatchObject({ size: 22, color: "#797979" });
});
