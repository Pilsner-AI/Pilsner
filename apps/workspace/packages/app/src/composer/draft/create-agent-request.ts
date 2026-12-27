import type { AgentSessionConfig } from "@getpaseo/protocol/agent-types";
import type {
  AgentSnapshotPayload,
  CreateAgentRequestMessage,
  CreationSnapshot,
} from "@getpaseo/protocol/messages";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { prepareImageAttachmentsForSend } from "@/attachments/service";
import type { AttachmentMetadata } from "@/attachments/types";

export interface WorkspaceDraftAgentRequest {
  workspaceId: string;
  config: AgentSessionConfig;
  text: string;
  clientMessageId: string;
  images?: AttachmentMetadata[];
  attachments?: CreateAgentRequestMessage["attachments"];
}

/** A failed first prompt can leave a durable agent whose chat owns the failure. */
export function savedAgentAfterPromptFailure(creation: CreationSnapshot | undefined) {
  if (
    creation?.phase === "failed" &&
    creation.failedStage === "prompt" &&
    !creation.outcomeUnknown &&
    creation.agent &&
    creation.agent.id === creation.agentId &&
    creation.agent.workspaceId === creation.workspaceId
  ) {
    return creation.agent;
  }
}

export async function createDraftAgent(
  client: DaemonClient,
  request: Parameters<DaemonClient["createAgent"]>[0],
): Promise<AgentSnapshotPayload> {
  let savedAgent: AgentSnapshotPayload | undefined;
  try {
    return await client.createAgent({
      ...request,
      onEvent: (snapshot) => {
        savedAgent = savedAgentAfterPromptFailure(snapshot);
        request.onEvent?.(snapshot);
      },
    });
  } catch (error) {
    if (savedAgent) return savedAgent;
    throw error;
  }
}

/**
 * Shared by the workspace draft tab and by the new-workspace screen when it finishes creation
 * after the user has already navigated away and no draft tab will ever mount.
 */
export async function requestWorkspaceDraftAgent(
  client: DaemonClient,
  request: WorkspaceDraftAgentRequest,
): Promise<AgentSnapshotPayload> {
  const imagePayload = await prepareImageAttachmentsForSend({ client, images: request.images });
  const mergedAttachments = [...(request.attachments ?? []), ...(imagePayload.attachments ?? [])];
  return await createDraftAgent(client, {
    config: request.config,
    workspaceId: request.workspaceId,
    clientMessageId: request.clientMessageId,
    ...(request.text ? { initialPrompt: request.text } : {}),
    ...(imagePayload.images ? { images: imagePayload.images } : {}),
    ...(mergedAttachments.length > 0 ? { attachments: mergedAttachments } : {}),
  });
}
