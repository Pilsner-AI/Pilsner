import { i18n } from "@/i18n/i18next";
import { confirmDialog } from "@/utils/confirm-dialog";

export function confirmAudioSharing(host: string): Promise<boolean> {
  const label = host.replace(/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/g, "").trim();
  if (!label) return Promise.resolve(false);
  return confirmDialog({
    title: i18n.t("message.dictation.shareTitle"),
    message: i18n.t("message.dictation.shareMessage", { host: label.slice(0, 100) }),
    confirmLabel: i18n.t("message.dictation.shareStart"),
    cancelLabel: i18n.t("common.actions.cancel"),
  });
}
