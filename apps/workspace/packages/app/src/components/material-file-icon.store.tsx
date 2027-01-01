import type { ComponentType } from "react";
import File from "lucide-react-native/icons/file";
import FileCode from "lucide-react-native/icons/file-code";
import FileImage from "lucide-react-native/icons/file-image";
import FileText from "lucide-react-native/icons/file-text";
import { useUnistyles } from "react-native-unistyles";
import type { PanelIconProps } from "@/panels/panel-registry";

const IMAGE_EXTENSION = /\.(?:avif|gif|heic|ico|jpe?g|png|svg|webp)$/i;
const TEXT_EXTENSION = /\.(?:adoc|log|md|mdx|rst|txt)$/i;
const CODE_EXTENSION = /\.(?:c|cc|cjs|cpp|cs|css|go|h|hpp|html?|java|jsx?|json|kt|kts|lua|mjs|php|py|rb|rs|sh|sql|svelte|swift|toml|tsx?|vue|xml|ya?ml|zig)$/i;

export function MaterialFileIcon({ fileName, size }: { fileName: string; size: number }) {
  const { theme } = useUnistyles();
  const Icon = IMAGE_EXTENSION.test(fileName)
    ? FileImage
    : TEXT_EXTENSION.test(fileName)
      ? FileText
      : CODE_EXTENSION.test(fileName)
        ? FileCode
        : File;
  return <Icon size={size} color={theme.colors.foregroundMuted} />;
}

export function createMaterialFileIcon(fileName: string): ComponentType<PanelIconProps> {
  return function GenericFileIcon({ size }: PanelIconProps) {
    return <MaterialFileIcon fileName={fileName} size={size} />;
  };
}
