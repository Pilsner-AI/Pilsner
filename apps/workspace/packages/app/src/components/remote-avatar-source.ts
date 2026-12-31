export function remoteAvatarSource(url?: string | null) {
  return url ? { uri: url } : null;
}
