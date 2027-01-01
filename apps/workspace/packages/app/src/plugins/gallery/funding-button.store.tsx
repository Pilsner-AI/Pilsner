import Heart from "lucide-react-native/icons/heart";
import type { TFunction } from "i18next";
import type { ResolvedPluginFundingLink } from "@getpaseo/protocol/plugin-registry";
import { Button } from "@/components/ui/button";
import { openExternalUrl } from "@/utils/open-external-url";
import { galleryFundingButtonLabel } from "./funding-label";

export function FundingButton({ entry, t }: { entry: ResolvedPluginFundingLink; t: TFunction }) {
  return (
    <Button
      variant="outline"
      onPress={() => void openExternalUrl(entry.url)}
      numberOfLines={1}
      testID={`funding-button-${entry.platform ?? "custom"}`}
      leftIcon={(color: string) => <Heart size={14} color={color} />}
    >
      {galleryFundingButtonLabel(entry, t)}
    </Button>
  );
}
