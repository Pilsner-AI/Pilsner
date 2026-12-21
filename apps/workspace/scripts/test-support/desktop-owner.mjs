// Provide only one-use, origin-bound desktop tickets to a disposable Chromium page.
import assert from "node:assert/strict";

export async function desktopOwner(context, endpoint, snapshot, cli) {
  const base = "http://" + endpoint.listen;
  let ticketsIssued = 0;
  await context.route("**/*", req =>
    req.request().url().startsWith(base + "/") ? req.continue() : req.abort());
  await context.routeWebSocket("**", ws =>
    ws.url() === "ws://" + endpoint.listen + "/ws" ? ws.connectToServer() : ws.close());
  await context.exposeBinding("fixtureIssueDesktopTicket", ({ frame, page: source }, target) => {
    const current = snapshot();
    if (source !== page || frame !== page.mainFrame() || new URL(frame.url()).origin !== base ||
        target !== endpoint.listen || current.listen !== target || current.serverId !== endpoint.serverId) {
      return null;
    }
    // The trusted side uses the CLI's owner channel. Only a one-use daemon
    // ticket is returned to the renderer, just as in the packaged desktop.
    const { ticket } = cli("rpc", "desktop.ticket", "{}");
    assert.ok(typeof ticket === "string" && /^pdt1_[a-f0-9]{64}$/.test(ticket), "Expected a one-use desktop ticket");
    ticketsIssued += 1;
    return ticket;
  });
  await context.addInitScript(({ listen, origin }) => {
    if (location.origin !== origin || window !== window.top) return;
    window.__PASEO_INITIAL_DAEMON_CONNECTION__ = { listen };
    window.pilsnerLocalHost = {
      current: () => listen,
      onMove: () => {},
      ticket: target => window.fixtureIssueDesktopTicket(target),
    };
  }, { listen: endpoint.listen, origin: base });

  const page = await context.newPage();
  return { page, ticketCount: () => ticketsIssued };
}
