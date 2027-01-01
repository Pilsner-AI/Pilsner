import type { TFunction } from "i18next";
import type { ResolvedPluginFundingLink } from "@getpaseo/protocol/plugin-registry";

export function galleryFundingButtonLabel(entry: ResolvedPluginFundingLink, t: TFunction): string {
  if (entry.label) return entry.label;
  if (entry.platform) {
    return t(`settings.plugins.gallery.actions.sponsorPlatforms.${entry.platform}`);
  }
  return t("settings.plugins.gallery.actions.sponsor");
}
