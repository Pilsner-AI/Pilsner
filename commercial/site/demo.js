// The preview is local sample data. Nothing here connects to a developer host.
const examples = [
  {
    task: "Fix search ranking",
    branch: "fix/search-ranking",
    provider: "Codex",
    icon: "codex",
    state: "Ready for review",
    prompt: "Rank exact matches first, even when the query has extra spaces.",
    steps: ["Read search.rs and index.rs", "Edited 2 files", "Ran cargo test search"],
    result: "Exact titles now come first. I added coverage for whitespace and mixed case.",
    command: "cargo test search",
    tests: ["exact_match_first", "search_trims_spaces", "search_mixed_case"],
    files: [
      ["src/search.rs", 42, [
        " fn rank(title: &str, query: &str) -> u8 {",
        "-    if title.contains(query) {",
        "+    let query = query.trim();",
        "+    if title.eq_ignore_ascii_case(query) {",
        "+        return 2;",
        "+    }",
        "+    if title.contains(query) {",
        "         return 1;",
        "     }",
        "     0",
        " }",
      ]],
      ["tests/search.rs", 19, [
        " #[test]",
        "+fn exact_match_first() {",
        "+    let hits = search(\"  Atlas  \");",
        "+    assert_eq!(hits[0].title, \"Atlas\");",
        "+}",
        "+",
        "+#[test]",
        " fn partial_results() {",
        "     assert!(!search(\"At\").is_empty());",
        " }",
      ]],
    ],
  },
  {
    task: "Add offline mode",
    branch: "feat/offline",
    provider: "Claude Code",
    icon: "claude",
    state: "Working",
    prompt: "Keep saved maps available when the connection drops.",
    steps: ["Read the map loader", "Updated the cache fallback", "Checking reconnect behavior"],
    result: "Saved maps open offline. I'm checking that a reconnect fetches the newest revision.",
    command: "cargo test offline",
    tests: ["reads_cached_map", "cache_miss_explained", "refresh_on_reconnect"],
    files: [
      ["src/maps.rs", 76, [
        " async fn load(id: MapId) -> Result<Map> {",
        "-    fetch_map(id).await",
        "+    match fetch_map(id).await {",
        "+        Ok(map) => cache.save(map),",
        "+        Err(Error::Offline) => cache.get(id),",
        "+        Err(e) => Err(e),",
        "+    }",
        " }",
      ]],
      ["src/cache.rs", 8, [
        " impl Cache {",
        "+    fn get(&self, id: MapId) -> Result<Map> {",
        "+        self.items.get(&id).cloned()",
        "+            .ok_or(Error::NotSaved)",
        "+    }",
        " }",
      ]],
    ],
  },
  {
    task: "Update API docs",
    branch: "docs/map-export",
    provider: "OpenCode",
    icon: "opencode",
    state: "Complete",
    prompt: "Document how to export a saved map as GeoJSON.",
    steps: ["Inspected the export handler", "Edited the API guide", "Checked the example response"],
    result: "The guide includes a request, a sample response, and the error returned for a missing map.",
    command: "cargo test --doc",
    tests: ["export::geojson", "export::missing_map"],
    files: [
      ["docs/api.md", 24, [
        " ## Map exports",
        "-Export a saved map.",
        "+Export a saved map as GeoJSON.",
        "+",
        "+    GET /maps/42/export",
        "+",
        "+Returns a FeatureCollection.",
        "+An unknown map returns HTTP 404.",
      ]],
    ],
  },
];
const byId = (id) => document.getElementById(id);
const betaRelease = document.querySelector('[data-release="beta"]');
if (betaRelease && new URLSearchParams(location.search).get("channel") === "beta") {
  const stableRelease = document.querySelector('[data-release="stable"]');
  if (stableRelease) stableRelease.hidden = true;
  betaRelease.hidden = false;
  const channels = byId("releases").querySelectorAll(".channels a");
  channels.forEach((channel) => channel.removeAttribute("aria-current"));
  const betaChannel = [...channels].find((channel) => channel.textContent.trim() === "Beta");
  betaChannel?.setAttribute("aria-current", "page");
}
let active = examples[0];
let selectedFile = 0;
const tasks = Array.from(document.querySelectorAll("[data-task]"));
const panels = Array.from(document.querySelectorAll("[data-pane]"));

function showFile(index) {
  selectedFile = index;
  const [, first, lines] = active.files[index];
  let row = first;
  const elements = lines.map((text) => {
    const line = document.createElement("span");
    if (text.startsWith("-")) line.className = "remove-line";
    else if (text.startsWith("+")) line.className = "add-line";
    const number = document.createElement("span");
    number.className = "line-no";
    number.setAttribute("aria-hidden", "true");
    number.textContent = line.className === "remove-line" ? "" : String(row++);
    line.append(number, text.charAt(0) + " " + text.slice(1));
    return line;
  });
  for (const [i, button] of Array.from(byId("demo-files").children).entries()) {
    button.setAttribute("aria-pressed", String(i === index));
  }
  byId("demo-source").replaceChildren(...elements);
  byId("demo-source").scrollLeft = 0;
}

function pane(name) {
  for (const button of panels) {
    button.setAttribute("aria-pressed", String(button.dataset.pane === name));
  }
  byId("diff-pane").hidden = name !== "changes";
  byId("terminal-pane").hidden = name !== "terminal";
  byId("demo-details").dataset.active = name;
}

function switchTask(index) {
  active = examples[index];
  tasks.forEach((button, i) => button.setAttribute("aria-pressed", String(i === index)));
  byId("demo-title").textContent = active.task;
  byId("demo-branch").textContent = active.branch;
  byId("demo-provider").textContent = active.provider;
  byId("demo-logo").setAttribute("href", "#" + active.icon);
  byId("demo-prompt").textContent = active.prompt;
  byId("demo-answer").textContent = active.result;
  byId("demo-status").textContent = active.state;
  byId("demo-status").dataset.status = active.icon;
  byId("demo-steps").replaceChildren(...active.steps.map((text) => {
    const li = document.createElement("li");
    li.textContent = text;
    return li;
  }));
  byId("demo-files").replaceChildren(...active.files.map(([file, , patch], i) => {
    const button = document.createElement("button");
    button.type = "button";
    const additions = patch.filter((line) => line.startsWith("+")).length;
    const removals = patch.filter((line) => line.startsWith("-")).length;
    const plus = document.createElement("span");
    const minus = document.createElement("span");
    plus.textContent = "+" + additions;
    minus.textContent = "-" + removals;
    button.append(file, plus, minus);
    button.addEventListener("click", () => showFile(i));
    return button;
  }));
  showFile(0);
  byId("demo-command").textContent = "$ " + active.command;
  byId("demo-output").textContent = [
    "running " + active.tests.length + " tests",
    ...active.tests.map((test) => "test " + test + " ... ok"),
    "",
    "test result: ok. " + active.tests.length + " passed; 0 failed",
  ].join("\n");
}
if (byId("workspace") && !byId("workspace").closest("[hidden]")) {
  switchTask(0);
  tasks.forEach((button, index) => button.addEventListener("click", () => switchTask(index)));
  panels.forEach((button) => button.addEventListener("click", () => pane(button.dataset.pane)));
  byId("demo-reveal").addEventListener("click", () => {
    pane("changes");
    byId("demo-files").children[selectedFile].focus();
  });
}

const counts = ["server-count", "local-count", "viewer-count"].map(byId);
if (counts.every(Boolean)) {
  const updateCount = () => {
    const [servers, local] = counts.map((input) => input.valueAsNumber);
    const total = servers + local;
    byId("machine-count").textContent = counts.every((input) =>
      input.validity.valid && Number.isInteger(input.valueAsNumber))
      ? total.toLocaleString("en-US") + (total === 1 ? " enrolled machine" : " enrolled machines")
      : "Use whole numbers from 0 to 10,000.";
  };
  counts.forEach((input) => input.addEventListener("input", updateCount));
  updateCount();
}

const menu = byId("nav-toggle");
const contact = byId("contact-form");
if (contact && !contact.closest("[hidden]")) {
  const fields = contact.elements;
  const status = byId("contact-status");
  const submit = contact.querySelector('[type="submit"]');
  const check = byId("contact-check");
  const online = contact.dataset.contactMode === "public";
  const feedback = (text, error = false) => {
    status.textContent = text;
    status.toggleAttribute("data-error", error);
  };
  const selectTopic = () => {
    const value = location.hash.slice(1);
    if ([...fields.topic.options].some((item) => item.value === value)) fields.topic.value = value;
  };
  selectTopic();
  window.addEventListener("hashchange", selectTopic);
  let proof = "", widget, saved, pending = false;
  const preview = contact.dataset.contactMode === "preview";
  const refresh = () => { submit.disabled = pending || preview || (online && !proof); };
  if (preview) feedback("This preview is read-only. Visit pilsner.app/contact to send a message.");
  if (online) {
    check.hidden = false;
    const script = document.createElement("script");
    script.src = "https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit";
    script.async = true;
    const unavailable = () => {
      proof = "";
      refresh();
      feedback("The spam check could not load. Check your connection and reload this page.", true);
    };
    script.onerror = unavailable;
    script.onload = () => {
      widget = window.turnstile.render(check, {
        sitekey: contact.dataset.sitekey, action: "contact", theme: "light",
        size: check.clientWidth < 300 ? "compact" : "flexible", "response-field": false,
        callback(value) { proof = value; refresh(); if (!saved) feedback(""); },
        "error-callback": unavailable,
        "expired-callback"() { proof = ""; refresh(); },
      });
    };
    document.head.appendChild(script);
  }
  refresh();
  contact.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (pending || preview || (online && !proof)) return;
    const data = Object.fromEntries(new FormData(contact));
    if (!data.name.trim() || data.message.trim().length < 10) {
      feedback("Enter a name and at least ten characters in your message.", true);
      return;
    }
    const snapshot = JSON.stringify(data);
    if (saved?.snapshot !== snapshot) saved = { snapshot, id: crypto.randomUUID() };
    pending = true;
    refresh();
    for (const control of contact.querySelectorAll("input, select, textarea")) control.disabled = true;
    feedback("Sending your message...");
    try {
      const response = await fetch("/api/contact", {
        method: "POST", headers: { "Content-Type": "application/json" },
        credentials: "omit", redirect: "error", signal: AbortSignal.timeout(20000),
        body: JSON.stringify({ ...data, requestId: saved.id, ...(online ? {turnstileToken: proof} : {}) }),
      });
      if (response.ok && (await response.json()).ok === true) {
        saved = null;
        contact.reset();
        contact.hidden = true;
        const received = byId("contact-received");
        received.hidden = false;
        received.focus();
        return;
      }
      const errors = {
        400: "Please check your email address and message, then try again.",
        403: "The spam check expired. Complete it again to send your message.",
        429: "Too many attempts. Wait ten minutes before trying again.",
      };
      feedback(errors[response.status] || "Your message could not be confirmed. Please try again.", true);
    } catch {
      feedback("We couldn't confirm receipt. Check your connection and try again with the same message.", true);
    } finally {
      if (!contact.hidden) {
        pending = false;
        for (const control of contact.querySelectorAll("input, select, textarea")) control.disabled = false;
        if (online) { proof = ""; window.turnstile.reset(widget); }
        refresh();
        status.focus();
      }
    }
  });
}
const steps = Array.from(document.querySelectorAll(".tour-steps button"));
const nextStep = document.querySelector(".tour-next");
if (nextStep && !nextStep.closest("[hidden]")) {
  let current = 0;
  function review(index) {
    current = index;
    for (const [i, button] of steps.entries()) {
      button.setAttribute("aria-pressed", String(i === index));
      byId(button.getAttribute("aria-controls")).hidden = i !== index;
    }
    nextStep.querySelector("span").textContent =
      ["Check the evidence", "Verify the fix", "Start again"][index];
  }
  steps.forEach((button, i) => button.addEventListener("click", () => review(i)));
  nextStep.addEventListener("click", () => review((current + 1) % steps.length));
}
const links = byId("navigation");
function toggleMenu(show) {
  menu.setAttribute("aria-expanded", String(show));
  links.classList.toggle("is-open", show);
}
menu.addEventListener("click", () => toggleMenu(menu.getAttribute("aria-expanded") !== "true"));
links.addEventListener("click", () => toggleMenu(false));
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && links.classList.contains("is-open")) {
    toggleMenu(false);
    menu.focus();
  }
});

const search = byId("site-search");
if (typeof search?.showModal === "function") {
  const field = byId("search-query");
  const results = byId("search-results");
  const info = byId("search-info");
  const normalize = (text) => text.toLowerCase().replace(/[^a-z0-9]+/g, " ").trim();
  const pages = [...byId("search-pages").content.querySelectorAll("a")].map((link) => ({
    link,
    title: normalize(link.querySelector("strong").textContent),
    terms: normalize(link.dataset.terms),
    description: normalize(link.querySelector("span").textContent),
  }));
  function filter() {
    const query = normalize(field.value);
    const words = query.split(" ");
    const matches = [];
    for (const page of pages) {
      let score = 0;
      for (const word of words) {
        if (page.title.includes(word)) score += 5;
        else if (page.terms.includes(word)) score += 3;
        else if (page.description.includes(word)) score += 1;
        else { score = 0; break; }
      }
      if (score) matches.push({ link: page.link, score });
    }
    if (query) matches.sort((a, b) => b.score - a.score);
    const count = matches.length;
    info.textContent = !query ? "Browse all pages" : !count
      ? "No matches. Try a tool name, worktree or --output-schema."
      : count + (count === 1 ? " result" : " results");
    results.replaceChildren(...matches.map((match) => match.link));
    results.scrollTop = 0;
  }
  function openSearch() {
    toggleMenu(false);
    field.value = "";
    filter();
    search.showModal();
    field.focus();
  }
  for (const opener of document.querySelectorAll("[data-search]")) {
    opener.hidden = false;
    opener.addEventListener("click", openSearch);
  }
  field.addEventListener("input", filter);
  byId("close-search").addEventListener("click", () => search.close());
  results.addEventListener("click", (event) => {
    if (event.target.closest("a")) search.close();
  });
  search.addEventListener("click", (event) => {
    if (event.target !== search) return;
    const rect = search.getBoundingClientRect();
    if (event.clientX < rect.left || event.clientX > rect.right ||
        event.clientY < rect.top || event.clientY > rect.bottom) search.close();
  });
  document.addEventListener("keydown", (event) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.defaultPrevented) return;
    const el = event.target;
    if (!search.open) {
      if (event.key !== "/" || el.isContentEditable || el.closest("input,textarea,select")) return;
      event.preventDefault();
      openSearch();
    } else if (event.key === "Escape") {
      event.preventDefault();
      search.close();
    } else if (el === field && event.key === "Enter") {
      event.preventDefault();
      results.firstElementChild?.click();
    } else if ((el === field || results.contains(el)) && ["ArrowUp", "ArrowDown"].includes(event.key)) {
      event.preventDefault();
      const direction = event.key === "ArrowDown" ? "nextElementSibling" : "previousElementSibling";
      const edge = event.key === "ArrowDown" ? results.firstElementChild : results.lastElementChild;
      (el === field ? edge : el[direction] || field)?.focus();
    }
  });
}

// Filtering never removes the underlying table from the static document.
const finder = document.querySelector(".comparisons");
if (finder) {
  const filters = Array.from(finder.querySelectorAll("[data-filter]"));
  const rows = Array.from(finder.querySelectorAll("[data-support]"));
  const reset = byId("compare-reset");
  function filterTools() {
    const selected = filters.filter((b) => b.getAttribute("aria-pressed") === "true");
    let count = 0;
    for (const row of rows) {
      row.hidden = !selected.every((b) => "YP".includes(row.dataset.support[b.dataset.filter]));
      if (!row.hidden) count++;
    }
    byId("compare-count").textContent = count + (count === 1 ? " tool" : " tools");
    reset.disabled = !selected.length;
  }
  for (const b of filters) b.addEventListener("click", () => {
    b.setAttribute("aria-pressed", String(b.getAttribute("aria-pressed") !== "true"));
    filterTools();
  });
  reset.addEventListener("click", () => {
    filters.forEach((b) => b.setAttribute("aria-pressed", "false"));
    filterTools();
    filters[0].focus();
  });
  finder.querySelector(".compare-tools").hidden = false;

  // Keep all eight columns in the document for wide screens and readers without JS.
  const compact = matchMedia("(max-width: 1010px)");
  const matrix = finder.querySelector(".matrix");
  const [groups, labels] = matrix.querySelector("thead").rows;
  const tool = groups.cells[0];
  const columns = Array.from(labels.cells);
  const pages = finder.querySelector(".matrix-pages");
  function selectColumns(button) {
    const selected = button.dataset.columns.split(",").map(Number);
    for (const choice of pages.children) choice.setAttribute("aria-pressed", String(choice === button));
    pages.hidden = !compact.matches;
    finder.querySelector(".matrix-hint").hidden = true;
    matrix.classList.toggle("compact", compact.matches);
    groups.hidden = compact.matches;
    tool.rowSpan = compact.matches ? 1 : 2;
    (compact.matches ? labels : groups).prepend(tool);
    columns.forEach((label, index) => {
      const hide = compact.matches && !selected.includes(index);
      label.hidden = hide;
      for (const row of rows) row.cells[index + 1].hidden = hide;
    });
  }
  for (const choice of pages.children) choice.addEventListener("click", () => selectColumns(choice));
  const resize = () => selectColumns(pages.querySelector('[aria-pressed="true"]'));
  compact.addEventListener("change", resize);
  resize();
}

function copyButton(source, label, style) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = style;
  button.textContent = label;
  button.setAttribute("aria-live", "polite");
  let timer;
  button.addEventListener("click", async () => {
    clearTimeout(timer);
    try {
      await navigator.clipboard.writeText(source.textContent.trim());
      button.textContent = "Copied";
    } catch {
      const range = document.createRange();
      range.selectNodeContents(source);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      button.textContent = "Text selected. Use Copy.";
    }
    timer = setTimeout(() => { button.textContent = label; }, 3500);
  });
  return button;
}

for (const quote of document.querySelectorAll('[data-page^="/use-cases/"] blockquote')) {
  quote.previousElementSibling.append(copyButton(quote, "Copy prompt", "copy-prompt"));
}

for (const code of document.querySelectorAll(".prose pre > code")) {
  if (code.closest("[hidden]")) continue;
  const block = code.parentElement;
  const tools = document.createElement("div");
  tools.className = "example-tools";
  const caption = document.createElement("span");
  caption.textContent = code.textContent.trimStart().startsWith("{") ? "JSON" : "Example";
  const wrap = document.createElement("button");
  wrap.type = "button";
  const toggle = (on) => {
    block.classList.toggle("wrap-code", on);
    wrap.textContent = on ? "Unwrap" : "Wrap";
    wrap.setAttribute("aria-pressed", String(on));
  };
  toggle(window.matchMedia("(max-width: 700px)").matches);
  wrap.addEventListener("click", () => toggle(!block.classList.contains("wrap-code")));
  tools.append(caption, wrap, copyButton(code, "Copy code", "copy-code"));
  block.before(tools);
}
