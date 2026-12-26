import { expect, test } from "../support/fixtures";
import { gotoAppShell } from "../support/helpers/app";
import { seedMockAgentWorkspace } from "../support/helpers/mock-agent";
import {
  expectRecordedAgentNotifications,
  installBrowserNotificationRecorder,
  reloadAndWaitForDevicePresence,
} from "../support/helpers/notification-settings";

test("pending plan sends a permission notification and clears when answered", async ({ page }) => {
  await installBrowserNotificationRecorder(page);
  await gotoAppShell(page);
  await reloadAndWaitForDevicePresence(page);
  const session = await seedMockAgentWorkspace({
    repoPrefix: "permission-notification-",
    title: "Permission notification fixture",
    initialPrompt: "Emit synthetic plan approval.",
  });
  try {
    await expectRecordedAgentNotifications(page, [
      { agentId: session.agentId, reason: "permission" },
    ]);
    const state = await session.client.fetchAgent({ agentId: session.agentId });
    expect(state?.agent.pendingPermissions).toHaveLength(1);
    await session.client.respondToPermission(
      session.agentId,
      state!.agent.pendingPermissions[0].id,
      { behavior: "allow" },
    );
    const completion = await session.client.waitForFinish(session.agentId, 15_000);
    expect(completion.status).toBe("idle");
  } finally {
    await session.cleanup();
  }
});
