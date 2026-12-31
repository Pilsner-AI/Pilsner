import { useState } from "react";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { AppearanceText as Text } from "@/appearance/text";
import { AdaptiveModalSheet } from "@/components/adaptive-modal-sheet";
import { SettingsCard, SettingsDetailRow } from "@/components/settings";
import notices from "./bundled-attributions.json";

export function SoftwareNoticesRow() {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [selected, setSelected] = useState<(typeof notices)[number] | null>(null);
  const title = t("settings.about.notices");
  return (
    <>
      <SettingsDetailRow
        label={title}
        onPress={() => setOpen(true)}
        testID="settings-software-notices"
      />
      {open ? (
        <AdaptiveModalSheet
          visible
          desktopMaxWidth={680}
          header={{
            title: selected?.name ?? title,
            back: selected ? { onPress: () => setSelected(null), accessibilityLabel: title } : undefined,
          }}
          onClose={() => {
            setOpen(false);
            setSelected(null);
          }}
          testID="software-notices"
        >
          {selected ? (
            <Text selectable style={styles.body} testID="software-notice-text">
              {selected.text}
            </Text>
          ) : (
            <SettingsCard>
              {notices.map((notice) => (
                <SettingsDetailRow
                  key={notice.name}
                  label={notice.name}
                  accessibilityLabel={notice.name}
                  hint={notice.license}
                  onPress={() => setSelected(notice)}
                />
              ))}
            </SettingsCard>
          )}
        </AdaptiveModalSheet>
      ) : null}
    </>
  );
}

const styles = StyleSheet.create((theme) => ({
  body: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.5,
  },
}));
