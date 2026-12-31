// Modified for Pilsner: keep documentation and feedback within Pilsner.
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import BookOpen from "lucide-react-native/icons/book-open";
import LifeBuoy from "lucide-react-native/icons/life-buoy";
import MessageSquare from "lucide-react-native/icons/message-square";
import ShieldCheck from "lucide-react-native/icons/shield-check";
import { Button } from "@/components/ui/button";
import { openExternalUrl } from "@/utils/open-external-url";
import { PILSNER_LINKS } from "@/utils/pilsner-links";

const links = [
  { name: "documentation", icon: BookOpen },
  { name: "support", icon: LifeBuoy },
  { name: "feedback", icon: MessageSquare },
  { name: "privacy", icon: ShieldCheck },
] as const;

export function CommunityLinks() {
  const { t } = useTranslation();
  return (
    <View style={styles.row}>
      {links.map(({ name, icon }) => (
        <Button
          key={name}
          variant="ghost"
          leftIcon={icon}
          onPress={() => void openExternalUrl(PILSNER_LINKS[name])}
          testID={`community-links-${name}`}
        >
          {t(`sidebar.help.${name}`)}
        </Button>
      ))}
    </View>
  );
}

const styles = StyleSheet.create(() => ({
  row: {
    flexDirection: "row",
    // Shrinks and wraps rather than running off a narrow phone screen.
    flexShrink: 1,
    flexWrap: "wrap",
    justifyContent: "center",
    alignItems: "center",
    gap: 0,
  },
}));
