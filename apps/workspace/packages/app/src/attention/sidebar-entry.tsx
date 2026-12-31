import { router, usePathname } from "expo-router";
import BellDot from "lucide-react-native/icons/bell-dot";
import { useTranslation } from "react-i18next";
import { SidebarHeaderRow } from "@/components/sidebar/sidebar-header-row";

export function NeedsYouSidebarEntry({ onBeforeNavigate }: { onBeforeNavigate?: () => void }) {
  const { t } = useTranslation();
  const pathname = usePathname();
  return (
    <SidebarHeaderRow
      icon={BellDot}
      label={t("needsYou.title")}
      onPress={() => {
        onBeforeNavigate?.();
        router.navigate("/needs-you");
      }}
      isActive={pathname === "/needs-you"}
      testID="sidebar-needs-you"
      variant="compact"
    />
  );
}
