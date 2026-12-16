// Modified for Pilsner. Upstream component exports are kept for existing view imports.
import Svg, { Path } from "react-native-svg";
import { withUnistyles } from "react-native-unistyles";
import type { Theme } from "@/styles/theme";
import {
  BRAND_BROWN,
  BRAND_DARK_WORDMARK,
  BRAND_GOLD,
  GLASS_PATH,
  GLASS_TRANSFORM,
  GLASS_VIEW_BOX,
  LOCKUP_HEIGHT,
  LOCKUP_VIEW_BOX,
  LOCKUP_WIDTH,
  WORDMARK_PATH,
  WORDMARK_TRANSFORM,
} from "./pilsner-brand.generated";

export interface PaseoLogoProps {
  size?: number;
  color?: string;
}

export interface PaseoLockupProps {
  height?: number;
  color?: string;
}

function Logo({ size = 64, color }: PaseoLogoProps) {
  return (
    <Svg width={size} height={size} viewBox={GLASS_VIEW_BOX} accessible accessibilityLabel="Pilsner">
      <Path d={GLASS_PATH} fill={color} />
    </Svg>
  );
}

function Lockup({ height = 22, color, wordmarkColor }: PaseoLockupProps & { wordmarkColor?: string }) {
  return (
    <Svg
      width={(height * LOCKUP_WIDTH) / LOCKUP_HEIGHT}
      height={height}
      viewBox={LOCKUP_VIEW_BOX}
      accessible
      accessibilityLabel="Pilsner"
    >
      <Path d={GLASS_PATH} transform={GLASS_TRANSFORM} fill={color} />
      <Path d={WORDMARK_PATH} transform={WORDMARK_TRANSFORM} fill={wordmarkColor ?? color} />
    </Svg>
  );
}

const ThemedLogo = withUnistyles(Logo, (theme: Theme) => ({
  color: theme.colorScheme === "dark" ? BRAND_GOLD : BRAND_BROWN,
}));
const ThemedLockup = withUnistyles(Lockup, (theme: Theme) => ({
  color: BRAND_GOLD,
  wordmarkColor: theme.colorScheme === "dark" ? BRAND_DARK_WORDMARK : BRAND_BROWN,
}));

export function PaseoLogo(props: PaseoLogoProps) {
  return props.color !== undefined ? <Logo {...props} /> : <ThemedLogo {...props} />;
}

export function PaseoLockup(props: PaseoLockupProps) {
  return props.color !== undefined ? <Lockup {...props} /> : <ThemedLockup {...props} />;
}
