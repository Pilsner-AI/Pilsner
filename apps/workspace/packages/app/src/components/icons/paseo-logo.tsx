// Modified for Pilsner. Upstream component exports are kept for existing view imports.
import Svg, { Path, Text } from "react-native-svg";
import { withUnistyles } from "react-native-unistyles";
import type { Theme } from "@/styles/theme";

const foreground = (theme: Theme) => ({ color: theme.colors.foreground });
export const PASEO_LOCKUP_WIDTH = 580;
export const PASEO_LOCKUP_HEIGHT = 144;
export const PASEO_LOCKUP_STROKE_WIDTH = 12;

const mark = "M29 132V17h56a38 38 0 0 1 0 76H52v39z M52 40v30h31a15 15 0 1 0 0-30z";

export interface PaseoLogoProps { size?: number; color?: string }
export interface PaseoLockupProps { height?: number; color?: string }

function Logo({ size = 64, color }: PaseoLogoProps) {
  return <Svg width={size} height={size} viewBox="0 0 144 144" accessible accessibilityLabel="Pilsner">
    <Path d={mark} fill={color} fillRule="evenodd" />
  </Svg>;
}
function Lockup({ height = 22, color }: PaseoLockupProps) {
  return <Svg width={(height * PASEO_LOCKUP_WIDTH) / PASEO_LOCKUP_HEIGHT} height={height} viewBox="0 0 580 144" accessible accessibilityLabel="Pilsner">
    <Path d={mark} fill={color} fillRule="evenodd" />
    <Text x="142" y="111" fill={color} fontSize="110" fontWeight="700">Pilsner</Text>
  </Svg>;
}

const ThemedLogo = withUnistyles(Logo, foreground);
const ThemedLockup = withUnistyles(Lockup, foreground);
export function PaseoLogo(props: PaseoLogoProps) {
  return props.color !== undefined ? <Logo {...props} /> : <ThemedLogo {...props} />;
}
export function PaseoLockup(props: PaseoLockupProps) {
  return props.color !== undefined ? <Lockup {...props} /> : <ThemedLockup {...props} />;
}
