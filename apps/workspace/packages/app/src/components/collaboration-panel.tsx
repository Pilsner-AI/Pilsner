import type { CollaborationComment, CollaborationMembership, CollaborationPresence, CollaborationRole, PairedWorkspaceDevice } from "@getpaseo/protocol/collaboration";
import type { DaemonClient } from "@getpaseo/client";
import * as Clipboard from "expo-clipboard";
import { useCallback, useEffect, useMemo, useState } from "react";
import { ActivityIndicator, Modal, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { PairedWorkspaceMembership } from "./paired-workspace-membership";

type CollaborationPanelProps = {
  client: DaemonClient | null;
  workspaceId: string;
  connected: boolean;
  visible: boolean;
  onClose: () => void;
};

const ROLES: CollaborationRole[] = ["viewer", "participant", "editor"];

function roleLabel(role: CollaborationRole): string {
  return role.charAt(0).toUpperCase() + role.slice(1);
}

function personLabel(membership: CollaborationMembership): string {
  return membership.subjectId || "Unnamed collaborator";
}

export function CollaborationPanel({
  client,
  workspaceId,
  connected,
  visible,
  onClose,
}: CollaborationPanelProps) {
  const [memberships, setMemberships] = useState<CollaborationMembership[]>([]);
  const [presence, setPresence] = useState<CollaborationPresence[]>([]);
  const [revision, setRevision] = useState(0);
  const [comments, setComments] = useState<CollaborationComment[]>([]);
  const [commentBody, setCommentBody] = useState("");
  const [commentBusy, setCommentBusy] = useState(false);
  const [inviteInput, setInviteInput] = useState("");
  const [acceptBusy, setAcceptBusy] = useState(false);
  const [role, setRole] = useState<CollaborationRole>("participant");
  const [invite, setInvite] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (!client || !connected || !workspaceId) return;
    setLoading(true);
    setError(null);
    try {
      const snapshot = await client.getCollaborationSnapshot(workspaceId);
      setMemberships(snapshot.memberships);
      setPresence(snapshot.presence);
      setRevision(snapshot.revision);
      const commentResult = await client.listCollaborationComments(workspaceId);
      setComments(commentResult.comments);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not load workspace collaborators");
    } finally {
      setLoading(false);
    }
  }, [client, connected, workspaceId]);

  const createComment = useCallback(async () => {
    const body = commentBody.trim();
    if (!client || !connected || !body) return;
    setCommentBusy(true);
    setError(null);
    try {
      const result = await client.createCollaborationComment({
        workspaceId,
        body,
        anchorKind: "timeline",
        anchorId: "workspace",
      });
      setComments((current) => [...current, result.comment]);
      setCommentBody("");
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not add comment");
    } finally {
      setCommentBusy(false);
    }
  }, [client, commentBody, connected, workspaceId]);

  const acceptInvite = useCallback(async () => {
    const invitation = inviteInput.trim();
    if (!client || !connected || !invitation) return;
    setAcceptBusy(true);
    setError(null);
    try {
      await client.acceptCollaborationInvite({ invitation, subjectId: client.clientId, subjectKind: "device" });
      setInviteInput("");
      await load();
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not accept invite");
    } finally {
      setAcceptBusy(false);
    }
  }, [client, connected, inviteInput, load]);

  useEffect(() => {
    if (visible) void load();
  }, [load, visible]);

  const online = useMemo(() => new Set(presence.map((entry) => entry.subjectId)), [presence]);
  function renderOtherMembers(devices: PairedWorkspaceDevice[]) {
    const listed = new Map(devices.map(device => [device.id, device.membership]));
    return memberships.map(membership => {
      const managed = membership.subjectKind === "device" && listed.get(membership.subjectId);
      if (managed && managed.id === membership.id && managed.revision >= membership.revision) return null;
      return (
        <View key={membership.id} style={styles.memberRow}>
          <View style={[styles.presence, online.has(membership.subjectId) && styles.presenceOnline]} />
          <View style={styles.memberCopy}>
            <Text style={styles.memberName}>{personLabel(membership)}</Text>
            <Text style={styles.memberMeta}>{roleLabel(membership.role)}{membership.revoked ? " · revoked" : ""}</Text>
          </View>
        </View>
      );
    });
  }
  const createInvite = useCallback(async () => {
    if (!client || !connected) return;
    setError(null);
    try {
      const result = await client.createCollaborationInvite(workspaceId, role);
      setInvite(result.invitation);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not create invite");
    }
  }, [client, connected, role, workspaceId]);

  return (
    <Modal visible={visible} transparent animationType="fade" onRequestClose={onClose}>
      <View style={styles.backdrop}>
        <View style={styles.panel} accessibilityViewIsModal>
          <View style={styles.header}>
            <View style={styles.headerCopy}>
              <Text style={styles.eyebrow}>ROAM</Text>
              <Text style={styles.title}>People in this workspace</Text>
              <Text style={styles.subtitle}>{revision ? `Revision ${revision}` : "Live collaboration"}</Text>
            </View>
            <Pressable onPress={onClose} accessibilityRole="button" accessibilityLabel="Close collaboration panel" style={styles.close}>
              <Text style={styles.closeText}>×</Text>
            </Pressable>
          </View>
          <ScrollView contentContainerStyle={styles.content}>
            {!connected ? <Text style={styles.notice}>Reconnect to manage collaborators.</Text> : null}
            {loading ? <ActivityIndicator color="#f1b24a" /> : null}
            {error ? <Text style={styles.error}>{error}</Text> : null}
            {memberships.length === 0 && !loading ? <Text style={styles.empty}>You are the only collaborator so far.</Text> : null}
            {visible && connected && client?.getLastServerInfoMessage()?.features?.pairedWorkspaceMembership ? (
              <PairedWorkspaceMembership key={workspaceId} client={client} workspaceId={workspaceId}
                renderOtherMembers={renderOtherMembers} onChange={() => void load()} />
            ) : renderOtherMembers([])}
            <View style={styles.commentCard}>
              <Text style={styles.sectionTitle}>Workspace notes</Text>
              {comments.length === 0 ? <Text style={styles.sectionCopy}>No comments yet.</Text> : null}
              {comments.map((comment) => (
                <View key={comment.id} style={styles.commentRow}>
                  <Text style={styles.commentAuthor}>{comment.authorId}</Text>
                  <Text style={styles.commentBody}>{comment.body}</Text>
                </View>
              ))}
              <TextInput
                value={commentBody}
                onChangeText={setCommentBody}
                placeholder="Leave a note for the team"
                placeholderTextColor="#748091"
                multiline
                maxLength={16_384}
                style={styles.commentInput}
                accessibilityLabel="Workspace comment"
              />
              <Pressable disabled={!connected || commentBusy || !commentBody.trim()} onPress={() => void createComment()} style={styles.secondaryButton}>
                <Text style={styles.secondaryText}>{commentBusy ? "Saving…" : "Add comment"}</Text>
              </Pressable>
            </View>
            <View style={styles.inviteCard}>
              <Text style={styles.sectionTitle}>Invite someone</Text>
              <Text style={styles.sectionCopy}>Choose the narrowest role they need. You can change or revoke it later.</Text>
              <View style={styles.roles}>
                {ROLES.map((candidate) => (
                  <Pressable
                    key={candidate}
                    onPress={() => setRole(candidate)}
                    accessibilityRole="radio"
                    accessibilityState={{ selected: role === candidate }}
                    style={[styles.role, role === candidate && styles.roleSelected]}
                  >
                    <Text style={[styles.roleText, role === candidate && styles.roleTextSelected]}>{roleLabel(candidate)}</Text>
                  </Pressable>
                ))}
              </View>
              <Pressable disabled={!connected || loading} onPress={() => void createInvite()} style={styles.primaryButton}>
                <Text style={styles.primaryText}>Create invite</Text>
              </Pressable>
              {invite ? (
                <Pressable onPress={() => void Clipboard.setStringAsync(invite)} style={styles.inviteToken} accessibilityRole="button">
                  <Text style={styles.tokenLabel}>Invite ready · tap to copy</Text>
                  <Text selectable style={styles.token}>{invite}</Text>
                </Pressable>
              ) : null}
            </View>
            <View style={styles.acceptCard}>
              <Text style={styles.sectionTitle}>Join with an invite</Text>
              <TextInput
                value={inviteInput}
                onChangeText={setInviteInput}
                placeholder="Paste a Pilsner invite"
                placeholderTextColor="#748091"
                autoCapitalize="none"
                style={styles.commentInput}
                accessibilityLabel="Collaboration invite"
              />
              <Pressable disabled={!connected || acceptBusy || !inviteInput.trim()} onPress={() => void acceptInvite()} style={styles.secondaryButton}>
                <Text style={styles.secondaryText}>{acceptBusy ? "Joining…" : "Accept invite"}</Text>
              </Pressable>
            </View>
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}

const styles = StyleSheet.create({
  backdrop: { flex: 1, alignItems: "center", justifyContent: "center", padding: 24, backgroundColor: "rgba(8, 12, 18, 0.68)" },
  panel: { width: "100%", maxWidth: 520, maxHeight: "92%", borderRadius: 18, backgroundColor: "#161b22", borderWidth: 1, borderColor: "#303946", overflow: "hidden" },
  header: { flexDirection: "row", justifyContent: "space-between", alignItems: "flex-start", padding: 24, borderBottomWidth: 1, borderBottomColor: "#2a323e" },
  headerCopy: { flex: 1, minWidth: 0, marginRight: 12 },
  eyebrow: { color: "#f1b24a", fontSize: 11, fontWeight: "800", letterSpacing: 1.6 },
  title: { color: "#f7f8fa", fontSize: 21, fontWeight: "700", marginTop: 5 },
  subtitle: { color: "#8f9baa", fontSize: 13, marginTop: 5 },
  close: { width: 34, height: 34, alignItems: "center", justifyContent: "center", borderRadius: 17, backgroundColor: "#222a35" },
  closeText: { color: "#dce3eb", fontSize: 24, lineHeight: 25 },
  content: { padding: 24, gap: 12 },
  notice: { color: "#f1b24a", backgroundColor: "#332814", borderRadius: 10, padding: 12, fontSize: 13 },
  error: { color: "#ff9f9f", backgroundColor: "#3a1e24", borderRadius: 10, padding: 12, fontSize: 13 },
  empty: { color: "#9ba7b5", fontSize: 14, paddingVertical: 10 },
  memberRow: { flexDirection: "row", alignItems: "center", paddingVertical: 10, borderBottomWidth: 1, borderBottomColor: "#252d37" },
  presence: { width: 9, height: 9, borderRadius: 5, backgroundColor: "#566170", marginRight: 12 },
  presenceOnline: { backgroundColor: "#62d69a" },
  memberCopy: { flex: 1 },
  memberName: { color: "#f7f8fa", fontSize: 15, fontWeight: "600" },
  memberMeta: { color: "#8f9baa", fontSize: 12, marginTop: 2 },
  inviteCard: { marginTop: 12, padding: 16, borderRadius: 14, backgroundColor: "#1e2631" },
  commentCard: { marginTop: 12, padding: 16, borderRadius: 14, backgroundColor: "#1b222c" },
  acceptCard: { marginTop: 12, padding: 16, borderRadius: 14, backgroundColor: "#1b222c" },
  commentRow: { paddingVertical: 8, borderBottomWidth: 1, borderBottomColor: "#2b3541" },
  commentAuthor: { color: "#f1b24a", fontSize: 12, fontWeight: "700" },
  commentBody: { color: "#d7dee8", fontSize: 13, lineHeight: 18, marginTop: 3 },
  commentInput: { minHeight: 72, marginTop: 12, padding: 10, borderRadius: 9, borderWidth: 1, borderColor: "#465365", color: "#f7f8fa", fontSize: 13, textAlignVertical: "top" },
  secondaryButton: { alignItems: "center", paddingVertical: 10, marginTop: 10, borderRadius: 9, backgroundColor: "#2a3544" },
  secondaryText: { color: "#dce3eb", fontWeight: "700", fontSize: 13 },
  sectionTitle: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" },
  sectionCopy: { color: "#9ba7b5", fontSize: 13, lineHeight: 18, marginTop: 5 },
  roles: { flexDirection: "row", flexWrap: "wrap", gap: 8, marginTop: 14 },
  role: { borderWidth: 1, borderColor: "#465365", borderRadius: 999, paddingHorizontal: 12, paddingVertical: 8 },
  roleSelected: { borderColor: "#f1b24a", backgroundColor: "#43321a" },
  roleText: { color: "#b7c1ce", fontSize: 12, fontWeight: "600" },
  roleTextSelected: { color: "#ffd27e" },
  primaryButton: { alignItems: "center", paddingVertical: 12, marginTop: 14, borderRadius: 10, backgroundColor: "#f1b24a" },
  primaryText: { color: "#231b0e", fontWeight: "800", fontSize: 14 },
  inviteToken: { marginTop: 12, padding: 12, borderRadius: 10, backgroundColor: "#11161d" },
  tokenLabel: { color: "#62d69a", fontSize: 12, fontWeight: "700" },
  token: { color: "#d7dee8", fontSize: 11, lineHeight: 16, marginTop: 6 },
});
