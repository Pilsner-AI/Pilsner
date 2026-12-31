import { requireOptionalNativeModule } from "expo-modules-core";
import { Platform } from "react-native";

export function supportsNativeDiffCanvas(): boolean {
  if (Platform.OS !== "ios") return true;
  const module = requireOptionalNativeModule<{ hasMetalDevice?: () => boolean }>("PaseoWindowLayout");
  // An older native shell cannot tell us if it is safe to mount a Metal canvas.
  return module?.hasMetalDevice?.() === true;
}
