import Constants from "expo-constants";
// Modified for Pilsner: display the product version separately from wire compatibility.
import appPackage from "../../../../package.json";
import protocolPackage from "../../../protocol/package.json";

function toVersionOrNull(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed = value.trim();
  if (trimmed.length === 0) {
    return null;
  }

  return trimmed;
}

export function resolveAppVersion(): string | null {
  const packageVersion = toVersionOrNull(appPackage?.version);
  if (packageVersion) {
    return packageVersion;
  }

  const expoVersion = toVersionOrNull(Constants.expoConfig?.version);
  if (expoVersion) {
    return expoVersion;
  }

  const manifestVersion = toVersionOrNull(
    (Constants as unknown as { manifest?: { version?: unknown } }).manifest?.version,
  );
  if (manifestVersion) {
    return manifestVersion;
  }

  return null;
}

// Older hosts infer support for arbitrary providers and explicit workspace recovery
// from the numeric prefix of hello.appVersion. They ignore its prerelease suffix.
export function resolveWireAppVersion(): string {
  const product = resolveAppVersion();
  return product ? `${protocolPackage.version}-pilsner.${product}` : protocolPackage.version;
}
