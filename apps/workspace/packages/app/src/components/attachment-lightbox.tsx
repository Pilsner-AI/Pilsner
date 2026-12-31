// Modified for Pilsner: add explicit review actions for selected local image bytes.
import { useOverlayRegistration, type KeyboardInputEvent } from "@/keyboard";
import { Modal } from "@/components/ui/modal";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Pressable, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import X from "lucide-react-native/icons/x";
import Copy from "lucide-react-native/icons/copy";
import Download from "lucide-react-native/icons/download";
import { useTranslation } from "react-i18next";
import {
  canReviewImage,
  runImageReviewAction,
  type ImageReviewAction,
  type ImageReviewResult,
  type ImageReviewTarget,
} from "@/attachments/image-review";
import type { AttachmentMetadata } from "@/attachments/types";
import {
  type AttachmentPreviewUrl,
  useAttachmentPreviewUrl,
} from "@/attachments/use-attachment-preview-url";
import { useRetainedPanelActive } from "@/components/retained-panel";
import { isWeb } from "@/constants/platform";
import { SPACING } from "@/styles/theme";
import { WindowChromeRootRegion } from "@/utils/desktop-window";
import { ZoomableImage } from "@/components/zoomable-viewport/image";
import type { ViewportSize } from "@/components/zoomable-viewport/geometry";
import { useGlobalOverlayLayer } from "@/lib/overlay-root";
import { WindowSafeArea } from "@/window-layout";

export type ImageLightboxSource =
  | {
      type: "attachment";
      metadata: AttachmentMetadata;
      review?: ImageReviewTarget;
    }
  | {
      type: "uri";
      uri: string;
      contentSize?: ViewportSize;
      review?: ImageReviewTarget;
    };

interface AttachmentLightboxProps {
  source: ImageLightboxSource | null;
  onClose: () => void;
}

const LIGHTBOX_FIT = { padding: SPACING[4], maxWidth: 960, maxHeight: 640 };

export function AttachmentLightbox({ source, onClose }: AttachmentLightboxProps) {
  const { t } = useTranslation();
  const metadata = source?.type === "attachment" ? source.metadata : null;
  const attachmentPreview = useAttachmentPreviewUrl(metadata);
  const image: AttachmentPreviewUrl =
    source?.type === "uri" ? { status: "ready", url: source.uri } : attachmentPreview;
  const url = image.status === "ready" ? image.url : null;
  const contentSize = source?.type === "uri" ? source.contentSize : undefined;
  const [errored, setErrored] = useState(false);
  const failed = errored || image.status === "failed";
  const panelActive = useRetainedPanelActive();
  const open = source !== null && panelActive;
  const modalLayer = useGlobalOverlayLayer("modal", open);

  useEffect(() => {
    setErrored(false);
  }, [metadata?.id, url]);

  // The image belongs to the panel that opened it and closes for good when that panel leaves the
  // screen. On web the Modal portals out of the hidden panel, and the hidden chat is frozen on the
  // next commit, so the lightbox must also unmount in this inactive commit (see MenuSurface).
  useEffect(() => {
    if (source !== null && !panelActive) onClose();
  }, [onClose, panelActive, source]);

  const handleOverlayKeyDown = useCallback(
    (event: KeyboardInputEvent) => {
      if (event.key !== "Escape") return false;
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return true;
    },
    [onClose],
  );
  const overlayHandle = useOverlayRegistration({
    keys: ["Escape"],
    active: open,
    layer: modalLayer,
    onKeyDown: handleOverlayKeyDown,
  });

  const review = source?.review;
  const reviewable = open && !failed && url !== null && review && canReviewImage(review.metadata);
  const activeRequest = useRef<AbortController | null>(null);
  const [feedback, setFeedback] = useState<{
    source: ImageLightboxSource;
    action: ImageReviewAction;
    result: ImageReviewResult | "pending";
  } | null>(null);
  useLayoutEffect(() => {
    if (!open) return;
    return () => {
      activeRequest.current?.abort();
      activeRequest.current = null;
    };
  }, [open, source, url, failed]);

  const runReview = useCallback(
    (action: ImageReviewAction) => {
      if (!source || !review || !reviewable || activeRequest.current) return;
      const controller = new AbortController();
      activeRequest.current = controller;
      setFeedback({ source, action, result: "pending" });
      void runImageReviewAction(
        action,
        review,
        controller.signal,
        () => activeRequest.current === controller,
      ).then((result) => {
        if (activeRequest.current !== controller) return;
        activeRequest.current = null;
        setFeedback({ source, action, result });
      });
    },
    [source, review, reviewable],
  );

  const actions = [
    ...(reviewable
      ? [
          {
            icon: Copy,
            label: t("message.attachments.copyImage"),
            onPress: () => runReview("copy"),
            testID: "attachment-lightbox-copy",
          },
          {
            icon: Download,
            label: t("message.attachments.saveImage"),
            onPress: () => runReview("save"),
            testID: "attachment-lightbox-save",
          },
        ]
      : []),
    {
      icon: X,
      label: t("message.attachments.closeImage"),
      onPress: onClose,
      testID: "attachment-lightbox-close",
    },
  ];
  const status = feedback?.source === source ? feedback : null;
  const statusText =
    status?.result === "unavailable"
      ? t("message.attachments.imageReviewUnavailable")
      : status?.result === "unsupported"
      ? status.action === "copy"
        ? t("message.attachments.imageCopyUnsupported")
        : t("message.attachments.imageSaveUnsupported")
      : status?.result === "failed"
      ? status.action === "copy"
        ? t("message.attachments.imageCopyFailed")
        : t("message.attachments.imageSaveFailed")
      : status?.result === "done"
      ? status.action === "copy"
        ? t("message.attachments.imageCopied")
        : t("message.attachments.imageSaved")
      : null;

  const handleImageError = useCallback(() => setErrored(true), []);

  if (!open) {
    return null;
  }

  return (
    <Modal transparent animationType="fade" statusBarTranslucent visible onRequestClose={onClose}>
      <View style={styles.root}>
        {/* The modal draws over the whole window: its insets are the window's, not the ones left
            where the image was opened (inside a sheet tab, the bottom one is already spent). */}
        <WindowSafeArea>
          <WindowChromeRootRegion corners="both">
            <View ref={overlayHandle.ref} tabIndex={isWeb ? -1 : undefined} style={styles.root}>
              <Pressable
                testID="attachment-lightbox-backdrop"
                tabIndex={isWeb ? -1 : undefined}
                accessibilityRole="button"
                accessibilityLabel={t("message.attachments.dismissImage")}
                onPress={onClose}
                style={styles.backdrop}
              />
              <LightboxImageArea>
                {failed ? (
                  <Text style={styles.errorText}>{t("message.attachments.imageLoadFailed")}</Text>
                ) : null}
                {!failed && url ? (
                  <ZoomableImage
                    accessibilityLabel={t("composer.attachments.openImage")}
                    actions={actions}
                    contentSize={contentSize}
                    fit={LIGHTBOX_FIT}
                    onError={handleImageError}
                    onPressOutsideContent={onClose}
                    style={styles.imageViewport}
                    testID="attachment-lightbox"
                    uri={url}
                  />
                ) : null}
                {statusText ? (
                  <View pointerEvents="none" style={styles.feedback}>
                    <Text accessibilityRole="alert" style={styles.errorText}>
                      {statusText}
                    </Text>
                  </View>
                ) : null}
              </LightboxImageArea>
            </View>
          </WindowChromeRootRegion>
        </WindowSafeArea>
      </View>
    </Modal>
  );
}

function LightboxImageArea({ children }: { children: ReactNode }) {
  const insets = useSafeAreaInsets();
  const style = useMemo(
    () => [
      styles.contentLayer,
      {
        paddingTop: insets.top,
        paddingRight: insets.right,
        paddingBottom: insets.bottom,
        paddingLeft: insets.left,
      },
    ],
    [insets.bottom, insets.left, insets.right, insets.top],
  );
  return (
    <View pointerEvents="box-none" style={style}>
      <View pointerEvents="box-none" style={styles.imageArea}>
        {children}
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  root: {
    flex: 1,
    minHeight: 0,
    minWidth: 0,
  },
  backdrop: {
    position: "absolute",
    top: 0,
    left: 0,
    right: 0,
    bottom: 0,
    backgroundColor: "rgba(0,0,0,0.9)",
  },
  contentLayer: {
    position: "absolute",
    top: 0,
    left: 0,
    right: 0,
    bottom: 0,
  },
  imageArea: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
  },
  imageViewport: {
    flex: 1,
    width: "100%",
    alignSelf: "center",
  },
  feedback: {
    position: "absolute",
    bottom: theme.spacing[4],
    maxWidth: "90%",
    padding: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    backgroundColor: theme.colors.surface2,
  },
  errorText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
  },
}));
