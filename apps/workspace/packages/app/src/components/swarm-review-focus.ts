import { AccessibilityInfo, findNodeHandle, Platform, type View } from "react-native";

export function focusReview(target: View | null) {
  if (!target) return;
  if (Platform.OS === "web") target.focus();
  else {
    const node = findNodeHandle(target);
    if (node !== null) AccessibilityInfo.setAccessibilityFocus(node);
  }
}
