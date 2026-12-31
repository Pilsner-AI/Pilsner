import { SvgXml } from "react-native-svg";
import { StyleSheet, Text, View } from "react-native";
import { createElement } from "react";
import type { ProviderIconComponent, ProviderIconProps } from "./provider-icons";

export const storeProviderIdentities = true;

const initials: Readonly<Record<string, string>> = Object.freeze({
  antigravity: "AG",
  claude: "CL",
  codex: "CX",
  copilot: "CP",
  kiro: "KI",
  minimax: "MM",
  omp: "OM",
  opencode: "OC",
  pi: "PI",
});

export function providerBadgeLetters(provider: string): string {
  if (Object.hasOwn(initials, provider)) return initials[provider];
  const [first, second] = provider.match(/[a-z0-9]+/gi) ?? [];
  if (!first) return "?";
  return (second ? first.charAt(0) + second.charAt(0) : first.slice(0, 2)).toUpperCase();
}

const badges = new Map<string, ProviderIconComponent>();
export function useProviderIcon(provider: string, _serverId?: string | null): ProviderIconComponent {
  const letters = providerBadgeLetters(provider);
  const cached = badges.get(letters);
  if (cached) return cached;
  const Badge: ProviderIconComponent = ({ size, color }) => (
    <View
      testID="store-provider-badge"
      accessible={false}
      accessibilityElementsHidden
      importantForAccessibility="no-hide-descendants"
      style={[styles.badge, { width: size, height: size, borderRadius: size * 0.23 }]}
    >
      <View style={[styles.tint, { backgroundColor: color }]} />
      <Text allowFontScaling={false} style={[styles.label, {
        color,
        fontSize: size * (letters.length > 1 ? 0.46 : 0.54),
      }]}>
        {letters}
      </Text>
    </View>
  );
  Badge.displayName = `ProviderBadge(${letters})`;
  badges.set(letters, Badge);
  return Badge;
}

export function useProviderIcons(_serverId?: string | null) {
  return useProviderIcon;
}

// The generic plugin icon API is separate from provider identity.
export function SvgIcon({ svg, size, color }: ProviderIconProps & { svg: string }) {
  return createElement(SvgXml, { xml: svg, width: size, height: size, color });
}

const styles = StyleSheet.create({
  badge: { alignItems: "center", justifyContent: "center", overflow: "hidden" },
  tint: { position: "absolute", top: 0, right: 0, bottom: 0, left: 0, opacity: 0.14 },
  label: { fontWeight: "700", includeFontPadding: false },
});
