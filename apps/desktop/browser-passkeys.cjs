const MAX_ACCOUNTS = 12;

function secureBrowserOrigin(url) {
  try {
    const parsed = new URL(url);
    if (parsed.username || parsed.password) return null;
    if (parsed.protocol === "https:") return parsed.origin;
    // Match the loopback origins Chromium considers trustworthy for development.
    if (parsed.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(parsed.hostname)) {
      return parsed.origin;
    }
  } catch {}
  return null;
}

function accountLabel(account, index) {
  const clean = value => {
    if (typeof value !== "string") return "";
    const text = value.replace(/[\p{Cc}\p{Cf}]+/gu, " ").trim();
    // Account names can differ at the end, such as by an email domain.
    return text.length <= 160 ? text : `${text.slice(0, 96)}...${text.slice(-61)}`;
  };
  const labels = [...new Set([clean(account.displayName), clean(account.name)].filter(Boolean))];
  return `${index + 1}. ${labels.join(" / ") || "Passkey"}`;
}

function installBrowserPasskeyChooser(session, { resolveRequest, showMessageBox, showPicker }) {
  let active = false;
  session.on("select-webauthn-account", (event, details, callback) => {
    event.preventDefault();
    if (active) {
      callback();
      return;
    }
    active = true;
    void (async () => {
      let selection;
      let controller;
      let request;
      let timeout;
      let detach = () => {};
      try {
        const { frame, accounts } = details;
        request = resolveRequest(frame, true);
        if (!request || !Array.isArray(accounts) || !accounts.length || accounts.length > MAX_ACCOUNTS) return;
        const origin = secureBrowserOrigin(frame.url);
        if (!origin) return;
        const ids = accounts.map(account => account?.credentialId);
        if (ids.some(id => typeof id !== "string" || !id) || new Set(ids).size !== ids.length) return;
        const labels = accounts.map(accountLabel);
        controller = new AbortController();
        const cancel = () => controller.abort();
        timeout = setTimeout(cancel, 60_000);
        timeout.unref();
        const navigate = details => {
          if (details.isMainFrame) cancel();
        };
        request.contents.on("did-start-navigation", navigate);
        request.contents.once("destroyed", cancel);
        request.contents.once("render-process-gone", cancel);
        request.window.once("closed", cancel);
        detach = () => {
          request.contents.removeListener("did-start-navigation", navigate);
          request.contents.removeListener("destroyed", cancel);
          request.contents.removeListener("render-process-gone", cancel);
          request.window.removeListener("closed", cancel);
        };
        const { response } = showPicker
          ? await showPicker(request.window, { origin, labels, signal: controller.signal })
          : await showMessageBox(request.window, {
            type: "question",
            title: "Choose a passkey",
            message: `Choose a passkey for ${origin}`,
            buttons: ["Cancel", ...labels],
            cancelId: 0,
            defaultId: 0,
            noLink: true,
            signal: controller.signal,
          });
        const current = resolveRequest(frame, false);
        if (!controller.signal.aborted && current?.contents === request.contents &&
            current.window === request.window && secureBrowserOrigin(frame.url) === origin &&
            Number.isInteger(response) && response > 0) {
          selection = ids[response - 1];
        }
      } catch {
        // An invalid or expired frame must cancel, not transfer the selection.
      } finally {
        clearTimeout(timeout);
        detach();
        active = false;
        if (selection === undefined) callback();
        else callback(selection);
      }
    })();
  });
}

module.exports = { installBrowserPasskeyChooser, secureBrowserOrigin };
