import Folder from "lucide-react-native/icons/folder";
import FolderGit2 from "lucide-react-native/icons/folder-git-2";
import Network from "lucide-react-native/icons/network";
import Smartphone from "lucide-react-native/icons/smartphone";
import SquareTerminal from "lucide-react-native/icons/square-terminal";

import type { SvgPathIconProps } from "@/components/icons/svg-path-icon";
import type { DesktopOpenTargetIcon } from "@/workspace/desktop-open-targets";

function RepositoryGlyph({ size = 16, color = "currentColor" }: SvgPathIconProps) {
  return <FolderGit2 size={size} color={color} accessible={false} />;
}

export {
  RepositoryGlyph as CodebergIcon,
  RepositoryGlyph as ForgejoIcon,
  RepositoryGlyph as GitHubIcon,
  RepositoryGlyph as GitLabIcon,
  RepositoryGlyph as GiteaIcon,
};

function PhoneGlyph({ size = 16, color = "currentColor" }: SvgPathIconProps) {
  return <Smartphone size={size} color={color} accessible={false} />;
}

export { PhoneGlyph as AppleIcon, PhoneGlyph as GooglePlayIcon };

export function TailscaleIcon({ size = 12, color = "currentColor" }: SvgPathIconProps) {
  return <Network size={size} color={color} accessible={false} />;
}

export function EditorTargetIcon({
  icon,
  size = 16,
  color = "currentColor",
}: SvgPathIconProps & { icon: DesktopOpenTargetIcon }) {
  const Glyph = icon.kind === "symbol" && icon.name === "folder" ? Folder : SquareTerminal;
  return <Glyph size={size} color={color} accessible={false} />;
}
