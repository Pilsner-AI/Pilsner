const sections = new Set([
  "general", "hosts", "appearance", "sidebar", "chat", "shortcuts", "notifications", "about",
]);
const staticRoutes = new Set(["sessions", "schedules", "open-project", "new"]);
const linkPrefix = /^(?:pilsner|paseo):\/\//i;

function segment(value) {
  try { return decodeURIComponent(value); } catch { return ""; }
}

function parseInternalLink(input) {
  if (typeof input !== "string" || input.length > 1024 || !linkPrefix.test(input) ||
      /[\s?#\\]/.test(input)) return null;
  // Validate raw path segments before a URL parser can collapse dot segments.
  const [authority, ...parts] = input.replace(linkPrefix, "").split("/");
  if (parts.at(-1) === "") parts.pop();
  const host = authority.toLowerCase();
  if (host === "h" && parts.length === 3) {
    const [serverId, kind, id] = parts.map(segment);
    const identifier = /^[a-zA-Z0-9][a-zA-Z0-9._~-]{0,255}$/;
    if (!identifier.test(serverId) || !identifier.test(id)) return null;
    if (kind === "agent") return { kind, serverId, agentId: id };
    if (kind === "workspace") return { kind, serverId, workspaceId: id };
  }
  if (host === "settings") {
    if (parts.length === 0) return { kind: "route", route: "/settings" };
    const section = parts.length === 1 ? segment(parts[0]).toLowerCase() : "";
    if (sections.has(section)) return { kind: "route", route: "/settings/" + section };
  }
  if (parts.length === 0 && staticRoutes.has(host)) return { kind: "route", route: "/" + host };
  return null;
}

function linkFromArgv(argv) {
  for (const arg of argv) {
    const target = parseInternalLink(arg);
    if (target) return target;
  }
  return null;
}

const readyChannel = "pilsner:navigation:ready";
const openChannel = "pilsner:navigation:open";

function installNavigation(ipcMain, trustedFrame) {
  const windows = new WeakMap();
  function send(state) {
    if (!state.frame || !state.pending) return;
    try {
      state.frame.send(openChannel, state.pending);
      state.pending = null;
    } catch {
      // The frame was replaced before delivery. Its successor can pull the target.
      state.frame = null;
    }
  }
  ipcMain.handle(readyChannel, (event) => {
    const state = windows.get(event.sender);
    if (!state?.committed || !trustedFrame(event)) return null;
    state.frame = event.senderFrame;
    send(state);
    return null;
  });
  return {
    attach(contents, rendererMatches) {
      const state = { frame: null, committed: false, pending: null };
      windows.set(contents, state);
      const clearFrame = () => {
        state.frame = null;
        state.committed = false;
      };
      contents.on("did-start-navigation", ({ isMainFrame, isSameDocument, url }) => {
        if (isMainFrame && !isSameDocument && rendererMatches(url)) clearFrame();
      });
      contents.on("did-navigate", (_event, url) => {
        state.committed = rendererMatches(url);
      });
      contents.on("render-process-gone", clearFrame);
    },
    open(contents, target) {
      const state = windows.get(contents);
      if (!state) return;
      state.pending = target;
      send(state);
    },
  };
}

module.exports = { installNavigation, linkFromArgv, parseInternalLink };
