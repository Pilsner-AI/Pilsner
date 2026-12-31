// Modified for Pilsner: use the live catalog across distribution channels.
import { useTranslation } from "react-i18next";
import { View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import Smartphone from "lucide-react-native/icons/smartphone";
import { Button } from "@/components/ui/button";
import { WaysToConnect } from "@/devices";
import { openExternalUrl } from "@/utils/open-external-url";
import { PILSNER_LINKS } from "@/utils/pilsner-links";

function openDownloads() {
  void openExternalUrl(PILSNER_LINKS.download).catch(console.error);
}

/** Get the app, then connect it the same ways the host's Devices settings offer. */
export function PhoneStep({ serverId }: { serverId: string }) {
  const { t } = useTranslation();

  return (
    <View style={styles.container}>
      <View style={styles.storeLinks}>
        <Button variant="outline" leftIcon={Smartphone} onPress={openDownloads}>
          {t("onboarding.setup.steps.phone.downloads")}
        </Button>
      </View>
      <WaysToConnect serverId={serverId} />
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: {
    gap: theme.spacing[6],
  },
  storeLinks: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: theme.spacing[2],
  },
}));
