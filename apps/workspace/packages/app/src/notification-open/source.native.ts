import * as Notifications from "expo-notifications";
import type { NotificationOpenSource, NotificationTap } from "./source";

function toTap(response: Notifications.NotificationResponse): NotificationTap {
  const { date, request } = response.notification;
  const { content, trigger } = request;
  // iOS reports seconds since the epoch. Android reports milliseconds.
  const receivedAtMs = Number.isFinite(date) ? (date < 1e11 ? date * 1000 : date) : NaN;
  // Direct APNs exposes custom fields on the push trigger; FCM uses content.data.
  const push = trigger && "type" in trigger && trigger.type === "push" ? trigger : null;
  const marker = push?.payload?.pilsnerActivity ?? content.data?.pilsnerActivity;
  const activity =
    marker === "1" ||
    (marker === undefined &&
      push !== null &&
      content.title === "Pilsner" &&
      content.body === "Open Pilsner to view activity.");
  return {
    id: request.identifier,
    receivedAtMs,
    activity,
    data: activity || marker !== undefined ? undefined : content.data,
  };
}

export function createNotificationOpenSource(): NotificationOpenSource {
  Notifications.setNotificationHandler({
    handleNotification: async () => ({
      shouldShowAlert: false,
      shouldShowBanner: false,
      shouldShowList: true,
      shouldPlaySound: false,
      shouldSetBadge: false,
    }),
  });
  return {
    subscribe(onTap) {
      const subscription = Notifications.addNotificationResponseReceivedListener((response) =>
        onTap(toTap(response)),
      );
      return () => subscription.remove();
    },
    async takeLaunchTap() {
      const response = Notifications.getLastNotificationResponse();
      return response ? toTap(response) : null;
    },
    acknowledge(tap) {
      const latest = Notifications.getLastNotificationResponse();
      if (!latest) return;
      const current = toTap(latest);
      if (current.id === tap.id && Object.is(current.receivedAtMs, tap.receivedAtMs)) {
        Notifications.clearLastNotificationResponse();
      }
    },
  };
}
