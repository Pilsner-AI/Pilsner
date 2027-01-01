import { useState } from "react";
import { useTranslation } from "react-i18next";
import { View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { AppearanceText as Text } from "@/appearance/text";
import { AdaptiveModalSheet } from "@/components/adaptive-modal-sheet";
import { SettingsCard, SettingsDetailRow } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { copyToClipboard } from "@/utils/copy-to-clipboard";
import { openExternalUrl } from "@/utils/open-external-url";

const consoleAddress = "http://127.0.0.1:8890/console";
const adminCommand =
  "./pilsner-enterprise --db /path/to/private/management.sqlite --trust-file /path/to/trusted/trust.json serve --credentials-file /path/to/private/credentials.json";
const recipientCommand =
  "./pilsner-enterprise --db /path/to/private/host-policy.sqlite --trust-file /path/to/trusted/trust.json setup ORG MACHINE --management-origin https://management.example --key-file /path/to/private/machine.key";

type Role = "admin" | "recipient";

export function EnterpriseSetupRow() {
  const { t } = useTranslation();
  const [page, setPage] = useState<Role | "choose" | null>(null);
  const title = t("settings.general.enterpriseSetup.title");
  const roleTitle = (role: Role) =>
    role === "admin"
      ? t("settings.general.enterpriseSetup.admin")
      : t("settings.general.enterpriseSetup.recipient");
  return (
    <>
      <SettingsDetailRow
        label={title}
        hint={t("settings.general.enterpriseSetup.hint")}
        onPress={() => setPage("choose")}
        testID="settings-enterprise-setup"
      />
      {page ? (
        <AdaptiveModalSheet
          visible
          desktopMaxWidth={640}
          header={{
            title: page === "choose" ? title : roleTitle(page),
            back:
              page === "choose"
                ? undefined
                : {
                    onPress: () => setPage("choose"),
                    accessibilityLabel: title,
                  },
          }}
          onClose={() => setPage(null)}
          testID="enterprise-setup"
        >
          {page === "choose" ? (
            <View style={styles.body}>
              <Text style={styles.copy}>
                {t("settings.general.enterpriseSetup.intro")}
              </Text>
              <SettingsCard>
                {(["admin", "recipient"] as const).map((role) => (
                  <SettingsDetailRow
                    key={role}
                    label={roleTitle(role)}
                    hint={
                      role === "admin"
                        ? t("settings.general.enterpriseSetup.adminHint")
                        : t("settings.general.enterpriseSetup.recipientHint")
                    }
                    onPress={() => setPage(role)}
                  />
                ))}
              </SettingsCard>
            </View>
          ) : (
            <SetupInstructions key={page} role={page} />
          )}
        </AdaptiveModalSheet>
      ) : null}
    </>
  );
}

function SetupInstructions({ role }: { role: Role }) {
  const { t } = useTranslation();
  const [message, setMessage] = useState("");
  const admin = role === "admin";
  const command = admin ? adminCommand : recipientCommand;
  const copy = async () => {
    try {
      await copyToClipboard(command);
      setMessage(t("settings.general.enterpriseSetup.copied"));
    } catch {
      setMessage(t("settings.general.enterpriseSetup.copyFailed"));
    }
  };
  return (
    <View style={styles.body}>
      {admin ? (
        <>
          <Text style={styles.copy}>
            {t("settings.general.enterpriseSetup.local")}
          </Text>
          <SettingsCard>
            <SettingsDetailRow
              label={t("settings.general.enterpriseSetup.open")}
              hint={consoleAddress}
              external
              onPress={() =>
                void openExternalUrl(consoleAddress).catch(() =>
                  setMessage(t("settings.general.enterpriseSetup.openFailed"))
                )
              }
            />
          </SettingsCard>
        </>
      ) : (
        <Text style={styles.copy}>
          {t("settings.general.enterpriseSetup.desktop")}
        </Text>
      )}
      <Text accessibilityRole="header" style={styles.title}>
        {admin
          ? t("settings.general.enterpriseSetup.start")
          : t("settings.general.enterpriseSetup.linux")}
      </Text>
      <Text style={styles.copy}>
        {admin
          ? t("settings.general.enterpriseSetup.command")
          : t("settings.general.enterpriseSetup.enroll")}
      </Text>
      <Text
        selectable
        style={styles.command}
        testID="enterprise-command-template"
      >
        {command}
      </Text>
      <Button variant="secondary" onPress={() => void copy()}>
        {t("settings.general.enterpriseSetup.copy")}
      </Button>
      {message ? (
        <Text accessibilityLiveRegion="polite" style={styles.copy}>
          {message}
        </Text>
      ) : null}
      <Text style={styles.copy}>
        {admin
          ? t("settings.general.enterpriseSetup.connect")
          : t("settings.general.enterpriseSetup.activate")}
      </Text>
      {admin ? (
        <Text style={styles.copy}>
          {t("settings.general.enterpriseSetup.scope")}
        </Text>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  body: { gap: theme.spacing[3] },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: "600",
  },
  copy: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.5,
  },
  command: {
    color: theme.colors.foreground,
    backgroundColor: theme.colors.surface2,
    padding: theme.spacing[3],
    borderRadius: theme.spacing[2],
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.5,
  },
}));
