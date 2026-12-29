const PREFIX = "pilsner-invite-v1.";
export const NATIVE_INVITATION_LIMIT = 4096;

export function isNativeInvitation(data: unknown): data is string {
  return (
    typeof data === "string" &&
    data.length > PREFIX.length &&
    data.length <= NATIVE_INVITATION_LIMIT &&
    data.startsWith(PREFIX) &&
    !/[^A-Za-z0-9_-]/.test(data.slice(PREFIX.length))
  );
}
