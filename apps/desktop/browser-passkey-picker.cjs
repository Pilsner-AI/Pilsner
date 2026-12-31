const { BrowserWindow, screen } = require("electron");

const page = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<title>Choose a passkey</title>
<style>
  :root { color-scheme: light dark; font: 15px/1.45 system-ui, sans-serif; }
  * { box-sizing: border-box; }
  body { margin: 0; padding: 18px; height: 100vh; display: flex; flex-direction: column; gap: 14px; background: Canvas; color: CanvasText; border: 1px solid GrayText; }
  h1 { font-size: 1.25em; margin: 0; }
  p { margin: 4px 0 0; }
  #origin, button { overflow-wrap: anywhere; }
  #origin { unicode-bidi: isolate; }
  #accounts { min-height: 0; overflow: auto; margin: 0; padding: 4px; list-style: none; }
  li + li { margin-top: 8px; }
  footer { margin-top: auto; display: flex; justify-content: flex-end; }
  button { font: inherit; color: ButtonText; background: ButtonFace; border: 1px solid GrayText; border-radius: 6px; padding: 7px 12px; cursor: pointer; text-align: start; }
  li button { width: 100%; }
  button:focus-visible { outline: 2px solid Highlight; outline-offset: 2px; }
</style>
</head>
<body>
<header><h1>Choose a passkey</h1><p>For <bdi id="origin" dir="ltr"></bdi></p></header>
<ul id="accounts" aria-label="Available passkeys"></ul>
<footer><button id="cancel" type="button">Cancel</button></footer>
</body>
</html>`;

function collectChoice(origin, labels) {
  return new Promise(resolve => {
    document.getElementById("origin").textContent = origin;
    const list = document.getElementById("accounts");
    const cancel = document.getElementById("cancel");
    const buttons = labels.map((label, index) => {
      const row = document.createElement("li");
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = label;
      button.addEventListener("click", event => { if (event.isTrusted) resolve(index + 1); });
      row.append(button);
      list.append(row);
      return button;
    });
    cancel.addEventListener("click", event => { if (event.isTrusted) resolve(0); });
    const controls = [cancel, ...buttons];
    document.addEventListener("keydown", event => {
      if (!event.isTrusted) return;
      if (event.key === "Escape") {
        event.preventDefault();
        resolve(0);
        return;
      }
      const index = controls.indexOf(document.activeElement);
      let next;
      if (event.key === "ArrowDown") next = controls[(index + 1) % controls.length];
      if (event.key === "ArrowUp") next = controls[(index + controls.length - 1) % controls.length];
      if (event.key === "Home") next = buttons[0];
      if (event.key === "End") next = buttons.at(-1);
      if (next) {
        event.preventDefault();
        next.focus();
      }
    });
    cancel.focus();
  });
}

async function showLinuxPasskeyPicker(parent, { origin, labels, signal }) {
  if (signal.aborted || parent.isDestroyed()) return { response: 0 };
  const { width, height } = screen.getDisplayMatching(parent.getBounds()).workAreaSize;
  const picker = new BrowserWindow({
    parent,
    modal: true,
    show: false,
    title: "Choose a passkey",
    width: Math.min(540, Math.max(1, width - 48)),
    height: Math.min(Math.max(260, 152 + labels.length * 76), Math.max(1, height - 96)),
    resizable: false,
    minimizable: false,
    maximizable: false,
    skipTaskbar: true,
    autoHideMenuBar: true,
    backgroundColor: "#ffffff",
    webPreferences: {
      partition: "pilsner-passkey-picker",
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      webSecurity: true,
      devTools: false,
    },
  });
  picker.removeMenu();
  const { webContents: contents } = picker;
  contents.setWindowOpenHandler(() => ({ action: "deny" }));
  for (const event of ["will-navigate", "will-frame-navigate", "will-redirect"]) {
    contents.on(event, details => details.preventDefault());
  }
  const close = () => { if (!picker.isDestroyed()) picker.destroy(); };
  const closed = new Promise(resolve => picker.once("closed", () => resolve(0)));
  contents.once("render-process-gone", close);
  signal.addEventListener("abort", close, { once: true });
  try {
    await picker.loadURL("data:text/html;charset=utf-8," + encodeURIComponent(page));
    const choice = contents.executeJavaScript(
      `(${collectChoice.toString()})(${JSON.stringify(origin)}, ${JSON.stringify(labels)})`,
    ).catch(() => 0);
    const ready = await contents.executeJavaScript('document.activeElement.id === "cancel"');
    if (!ready || signal.aborted || picker.isDestroyed()) return { response: 0 };
    picker.show();
    const response = await Promise.race([choice, closed]);
    return { response };
  } catch {
    return { response: 0 };
  } finally {
    signal.removeEventListener("abort", close);
    close();
  }
}

module.exports = { showLinuxPasskeyPicker };
