const { randomUUID } = require("node:crypto");

const WORLD = 1042;
const selectors = Object.freeze({
  buttons: "button, [role=button], input[type=button], input[type=submit], input[type=reset]",
  links: "a[href], [role=link]",
  fields: "input:not([type=hidden]):not([type=password]):not([type=file]):not([type=button]):not([type=reset]):not([type=submit]), textarea, select, [role=combobox], [role=textbox]",
});
const MAX_MARKS = 12;

function mark(token, selector, limit) {
  if (!document.body || document.hidden || !innerWidth || !innerHeight) return -1;
  globalThis.__pilsnerGuide?.clear();

  const host = document.createElement("div");
  host.setAttribute("aria-hidden", "true");
  host.dataset.pilsnerGuide = "";
  const shadow = host.attachShadow({ mode: "closed" });
  const style = (node, rules) => {
    for (const [name, value] of Object.entries(rules)) node.style.setProperty(name, value, "important");
  };
  style(host, {
    all: "initial", position: "fixed", inset: "0", "pointer-events": "none",
    "z-index": "2147483647", overflow: "hidden",
  });
  const targets = [];
  let selected = null;
  const width = innerWidth;
  const height = innerHeight;
  function geometry(node, full) {
    if (!node.isConnected || node.ownerDocument !== document || !node.matches(selector) ||
        node.matches("input[type=password], input[type=file], input[type=hidden]") ||
        node.closest("[aria-hidden=true], [aria-disabled=true], [inert], [hidden], :disabled")) return null;
    const rect = node.getBoundingClientRect();
    if (full && (rect.left < 0 || rect.top < 0 || rect.right > width || rect.bottom > height)) return null;
    const left = Math.max(0, rect.left), top = Math.max(0, rect.top);
    const right = Math.min(width, rect.right), bottom = Math.min(height, rect.bottom);
    if (right - left < 8 || bottom - top < 8 ||
        !node.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return null;
    const hit = document.elementFromPoint((left + right) / 2, (top + bottom) / 2);
    return hit && node.contains(hit) ? [left, top, right, bottom] : null;
  }
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT);
  for (let i = 0, node; targets.length < limit && i < 2500 && (node = walker.nextNode()); i++) {
    const rect = geometry(node, false);
    if (!rect) continue;
    const [left, top, right, bottom] = rect;
    const box = document.createElement("div");
    const badge = document.createElement("span");
    badge.textContent = String(targets.length + 1);
    style(box, {
      position: "absolute", left: left + "px", top: top + "px",
      width: (right - left) + "px", height: (bottom - top) + "px",
      "box-sizing": "border-box", border: "2px solid #ffcc49",
      "box-shadow": "inset 0 0 0 1px #1b1b1b, 0 0 0 1px #1b1b1b",
      "border-radius": "4px", "pointer-events": "none",
    });
    style(badge, {
      position: "absolute", top: "0", right: "0", padding: "1px 4px",
      background: "#ffcc49", color: "#161616", font: "bold 12px sans-serif",
      "border-radius": "0 0 0 4px", "pointer-events": "none",
    });
    box.append(badge);
    shadow.append(box);
    targets.push({ node, rect, box, badge });
  }
  if (!targets.length) return 0;

  const events = new AbortController();
  const clear = () => {
    clearTimeout(expiry);
    changes.disconnect();
    events.abort();
    host.remove();
    if (globalThis.__pilsnerGuide?.token === token) delete globalThis.__pilsnerGuide;
  };
  // Reordering a form can put an old outline on the wrong action.
  const changes = new MutationObserver(clear);
  const expiry = setTimeout(clear, 30_000);
  function paint(target, active) {
    const accent = active ? "#7ddfff" : "#ffcc49";
    style(target.box, { "border-color": accent, "border-width": active ? "4px" : "2px" });
    style(target.badge, { background: accent });
  }
  function revalidate(target) {
    if (!target || document.hidden || !host.isConnected || changes.takeRecords().length ||
        innerWidth !== width || innerHeight !== height) return false;
    const node = target.node;
    // Focus only a native button or link. A field highlight never authorizes focus.
    if (!node.matches("button, a[href]") || node.tabIndex < 0 || node.isContentEditable ||
        node.closest("[data-private], [data-sensitive], [contenteditable]:not([contenteditable=false])") ||
        (node.form ?? node.closest("form"))?.querySelector(
          "input[type=password], input[type=file], [autocomplete*=password i], [autocomplete*=cc- i]"
        )) return false;
    const rect = geometry(node, true);
    return rect?.every((value, i) => value === target.rect[i]) === true;
  }
  function target(index, action) {
    const candidate = targets[index - 1];
    if (action === "preview") {
      if (selected) paint(selected, false);
      selected = null;
      if (!revalidate(candidate)) { clear(); return false; }
      selected = candidate;
      paint(selected, true);
      return true;
    }
    const preview = selected;
    selected = null;
    if (action !== "focus" || preview !== candidate || !revalidate(candidate)) {
      clear();
      return false;
    }
    HTMLElement.prototype.focus.call(candidate.node, { preventScroll: true });
    const focused = document.activeElement === candidate.node;
    clear();
    return focused;
  }
  globalThis.__pilsnerGuide = { token, clear, target };
  for (const type of ["scroll", "pagehide", "pointerdown"]) {
    addEventListener(type, clear, { signal: events.signal, capture: true });
  }
  addEventListener("visibilitychange", () => {
    if (document.hidden) clear();
  }, { signal: events.signal, capture: true });
  addEventListener("resize", () => {
    if (innerWidth !== width || innerHeight !== height) clear();
  }, { signal: events.signal, capture: true });
  addEventListener("keydown", event => {
    if (event.key === "Escape" && event.isTrusted) clear();
  }, { signal: events.signal, capture: true });
  document.body.append(host);
  changes.observe(document.body, { subtree: true, childList: true, characterData: true,
    attributes: true, attributeFilter: ["hidden", "disabled", "inert", "aria-hidden", "aria-disabled", "type",
      "href", "tabindex", "contenteditable", "data-private", "data-sensitive", "autocomplete"] });
  return targets.length;
}

function execute(guest, code) {
  try {
    if (guest.isDestroyed()) return Promise.resolve(null);
    return guest.executeJavaScriptInIsolatedWorld(WORLD, [{ code }]).catch(() => null);
  } catch {
    return Promise.resolve(null);
  }
}

function erase(run) {
  return execute(run.guest, "if (globalThis.__pilsnerGuide?.token === " +
    JSON.stringify(run.token) + ") globalThis.__pilsnerGuide.clear();");
}

function guideForWindow() {
  let run = null;
  function stop(id) {
    if (run && (id === undefined || run.id === id)) {
      const previous = run;
      run = null;
      void erase(previous);
    }
  }
  return {
    stop,
    guestClosed(guest) {
      if (run?.guest === guest) stop();
    },
    async target(id, generation, index, action, isForeground) {
      const request = run;
      if (!request || !request.generation || request.id !== id || request.generation !== generation ||
          request.category === "fields" || request.busy || !request.current() || !isForeground() ||
          !Number.isInteger(index) || index < 1 || index > request.count ||
          (action !== "preview" && (action !== "focus" || request.preview !== index))) return false;
      request.busy = true;
      request.preview = null;
      const accepted = await execute(request.guest,
        "globalThis.__pilsnerGuide?.token === " + JSON.stringify(request.token) +
        " && globalThis.__pilsnerGuide.target(" + index + "," + JSON.stringify(action) + ")");
      if (run !== request || !request.current() || !isForeground() || accepted !== true) {
        if (run === request) stop();
        return false;
      }
      if (action === "preview") {
        request.preview = index;
        request.busy = false;
      } else {
        stop();
      }
      return true;
    },
    async show(id, guest, category, current, generation = null) {
      if (!Object.hasOwn(selectors, category) || !current()) return null;
      stop();
      const request = { id, guest, category, current, generation, token: randomUUID(), count: 0 };
      run = request;
      const code = "(" + mark.toString() + ")(" +
        JSON.stringify(request.token) + "," + JSON.stringify(selectors[category]) + "," + MAX_MARKS + ")";
      let result = await execute(guest, code);
      // Electron can select a webview before it receives the visibility change.
      for (const delay of [16, 32, 64, 128, 256]) {
        if (result !== -1 || run !== request || !current()) break;
        await new Promise(resolve => setTimeout(resolve, delay));
        if (run !== request || !current()) break;
        result = await execute(guest, code);
      }
      if (run !== request || !current() ||
          !Number.isInteger(result) || result < 0 || result > MAX_MARKS) {
        if (run === request) run = null;
        void erase(request);
        return null;
      }
      request.count = result;
      return result;
    },
  };
}
module.exports = { guideForWindow };
