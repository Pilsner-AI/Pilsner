import { useEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";

import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { FormTextInput } from "@/components/ui/form-field";
import { getDesktopHost } from "@/desktop/host";
import { usePaneContext } from "@/panels/pane-context";
import { createGuideNoteDraft, GUIDE_NOTE_LIMIT } from "./guide-note-draft";

const categories = ["buttons", "links", "fields"] as const;
type Category = (typeof categories)[number];

export function BrowserGuidePanel({
  browserId,
  focusAvailable = false,
  captureGuestFocus,
  onStop,
}: {
  browserId: string;
  focusAvailable?: boolean;
  captureGuestFocus?: () => (() => boolean) | null;
  onStop: () => void;
}) {
  const { t } = useTranslation();
  const { serverId, openTab } = usePaneContext();
  const request = useRef(0);
  const busy = useRef(false);
  const [workingTarget, setWorkingTarget] = useState(false);
  const [activeGuide, setActiveGuide] = useState<{
    token: string;
    count: number;
  } | null>(null);
  const [preview, setPreview] = useState<number | null>(null);
  const [focused, setFocused] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [result, setResult] = useState<
    number | "working" | "unavailable" | null
  >(null);

  useEffect(
    () => () => {
      request.current++;
      void getDesktopHost()
        ?.browser?.setGuide?.(browserId, null)
        .catch(() => {});
    },
    [browserId]
  );

  async function show(category: Category) {
    const current = ++request.current;
    const token =
      focusAvailable && category !== "fields" ? crypto.randomUUID() : undefined;
    busy.current = false;
    setWorkingTarget(false);
    setActiveGuide(null);
    setPreview(null);
    setFocused(false);
    setResult("working");
    let count: number | null | undefined;
    try {
      count = await getDesktopHost()?.browser?.setGuide?.(
        browserId,
        category,
        token
      );
    } catch {
      count = null;
    }
    if (current === request.current) {
      setResult(count ?? "unavailable");
      if (token && count) setActiveGuide({ token, count });
    }
  }

  async function selectTarget(index: number, action: "preview" | "focus") {
    const finishFocus = action === "focus" ? captureGuestFocus?.() : null;
    if (
      !activeGuide ||
      busy.current ||
      (action === "focus" && (preview !== index || !finishFocus))
    )
      return;
    const current = request.current;
    busy.current = true;
    setWorkingTarget(true);
    setPreview(null);
    let accepted = false;
    try {
      accepted =
        (await getDesktopHost()?.browser?.guideTarget?.(
          browserId,
          activeGuide.token,
          index,
          action
        )) === true;
    } catch {}
    if (current !== request.current) return;
    busy.current = false;
    setWorkingTarget(false);
    if (accepted && action === "preview") {
      setPreview(index);
    } else {
      const moved = accepted && action === "focus" && finishFocus?.() === true;
      setActiveGuide(null);
      setResult(moved ? null : "unavailable");
      setFocused(moved);
    }
  }

  function openNoteDraft() {
    const target = createGuideNoteDraft(serverId, note ?? "");
    if (!target) return;
    setNote(null);
    onStop();
    openTab(target);
  }

  const status = focused
    ? t("workspace.browser.guide.focused")
    : preview !== null
    ? t("workspace.browser.guide.previewed", { number: preview })
    : result === "working"
    ? t("workspace.browser.guide.working")
    : result === "unavailable"
    ? t("workspace.browser.guide.unavailable")
    : result === null
    ? t("workspace.browser.guide.limits")
    : result === 0
    ? t("workspace.browser.guide.none")
    : t("workspace.browser.guide.found", { count: result });

  return (
    <View style={styles.panel}>
      <View style={styles.row}>
        <Text style={styles.title}>{t("workspace.browser.guide.title")}</Text>
        <Button size="sm" variant="outline" onPress={onStop}>
          {t("workspace.browser.guide.stop")}
        </Button>
      </View>
      <Text style={styles.description}>
        {t("workspace.browser.guide.scope")}
      </Text>
      <View style={styles.row}>
        {categories.map((category) => (
          <Button
            key={category}
            size="sm"
            variant="secondary"
            onPress={() => void show(category)}
          >
            {t("workspace.browser.guide." + category)}
          </Button>
        ))}
      </View>
      {focusAvailable ? (
        <View style={styles.row}>
          <DropdownMenu>
            <DropdownMenuTrigger
              accessibilityLabel={t("workspace.browser.guide.previewChoice")}
              disabled={!activeGuide || workingTarget}
              style={styles.previewTrigger}
            >
              <Text style={styles.description}>
                {t("workspace.browser.guide.previewChoice")}
              </Text>
            </DropdownMenuTrigger>
            <DropdownMenuContent>
              {Array.from({ length: activeGuide?.count ?? 0 }, (_, index) => (
                <DropdownMenuItem
                  key={index}
                  onSelect={() => void selectTarget(index + 1, "preview")}
                >
                  {t("workspace.browser.guide.choice", { number: index + 1 })}
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
          <Button
            size="sm"
            disabled={preview === null || workingTarget}
            onPress={() => {
              if (preview !== null) void selectTarget(preview, "focus");
            }}
          >
            {t("workspace.browser.guide.moveFocus")}
          </Button>
        </View>
      ) : null}
      <Text
        accessibilityLiveRegion="polite"
        role="status"
        numberOfLines={2}
        style={focusAvailable ? styles.focusStatus : styles.description}
      >
        {status}
      </Text>
      {note === null ? (
        <View style={styles.row}>
          <Button size="sm" variant="ghost" onPress={() => setNote("")}>
            {t("workspace.browser.guide.writeNote")}
          </Button>
        </View>
      ) : (
        <>
          <FormTextInput
            accessibilityLabel={t("workspace.browser.guide.noteLabel")}
            placeholder={t("workspace.browser.guide.noteLabel")}
            multiline
            numberOfLines={2}
            maxLength={GUIDE_NOTE_LIMIT}
            initialValue=""
            onChangeText={setNote}
          />
          <Text style={styles.description}>
            {t("workspace.browser.guide.noteScope")}
          </Text>
          <View style={styles.row}>
            <Button size="sm" variant="outline" onPress={() => setNote(null)}>
              {t("common.actions.cancel")}
            </Button>
            <Button size="sm" disabled={!note.trim()} onPress={openNoteDraft}>
              {t("workspace.browser.guide.openDraft")}
            </Button>
          </View>
        </>
      )}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  panel: {
    paddingHorizontal: 12,
    paddingVertical: 8,
    gap: 6,
    borderBottomColor: theme.colors.border,
    borderBottomWidth: 1,
    backgroundColor: theme.colors.surface0,
  },
  row: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 },
  title: {
    color: theme.colors.foreground,
    fontWeight: "600",
    marginRight: "auto",
  },
  description: { color: theme.colors.foregroundMuted, fontSize: 12 },
  previewTrigger: {
    paddingHorizontal: 10,
    minHeight: 30,
    justifyContent: "center",
  },
  focusStatus: {
    color: theme.colors.foregroundMuted,
    fontSize: 12,
    lineHeight: 16,
    height: 32,
  },
}));
