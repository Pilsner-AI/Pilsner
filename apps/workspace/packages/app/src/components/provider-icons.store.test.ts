// @vitest-environment jsdom
import { type ReactElement } from "react";
import { Text, View } from "react-native";
import { describe, expect, it } from "vitest";
import { ACP_PROVIDER_ICON_SVGS } from "../assets/acp-provider-icons.store";
import { replaceProviderSnapshotIcons } from "../data/provider-icons";
import { remoteAvatarSource as ordinaryAvatar } from "./remote-avatar-source";
import { remoteAvatarSource } from "./remote-avatar-source.store";
import { providerBadgeLetters, useProviderIcon, useProviderIcons } from "./provider-icons.store";

describe("store provider identity", () => {
  it("distinguishes the built-in providers and has bounded text for other names", () => {
    const ids = ["antigravity", "claude", "codex", "copilot", "kiro", "minimax", "omp", "opencode", "pi"];
    expect(new Set(ids.map(providerBadgeLetters)).size).toBe(ids.length);
    expect(providerBadgeLetters("Example Agent")).toBe("EA");
    expect(providerBadgeLetters("")).toBe("?");
    expect(providerBadgeLetters("constructor")).toBe("CO");
  });

  it("renders local native text at the requested size and ignores host SVG branding", () => {
    replaceProviderSnapshotIcons("server", [{provider: "codex", iconSvg: '<svg><path d="M1 1"/></svg>'}]);
    try {
      const Badge = useProviderIcon("codex", "server");
      expect(useProviderIcons("server")("codex")).toBe(Badge);
      const direct = Badge as (input: {size: number; color: string}) => ReactElement<{
        style: unknown[]; accessible: boolean; children: ReactElement[];
      }>;
      const badge = direct({size: 18, color: "#123456"});
      expect(badge.type).toBe(View);
      expect(badge.props).toMatchObject({accessible: false, accessibilityElementsHidden: true});
      expect(badge.props.style[1]).toMatchObject({width: 18, height: 18});
      expect(badge.props.children[1]).toMatchObject({type: Text, props: {children: "CX"}});
    } finally {
      replaceProviderSnapshotIcons("server", []);
    }
  });

  it("has no atlas icons or automatic remote avatar source in the store profile", () => {
    const url = "https://avatar.example.invalid/user";
    expect(ACP_PROVIDER_ICON_SVGS).toEqual({});
    expect(remoteAvatarSource(url)).toBeNull();
    expect(ordinaryAvatar(url)).toEqual({uri: url});
  });
});
