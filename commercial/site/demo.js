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

for (const quote of document.querySelectorAll('[data-page^="/use-cases/"] blockquote')) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "copy-prompt";
  button.textContent = "Copy prompt";
  button.setAttribute("aria-live", "polite");
  let timer;
  button.addEventListener("click", async () => {
    clearTimeout(timer);
    try {
      await navigator.clipboard.writeText(quote.textContent.trim());
      button.textContent = "Copied";
    } catch {
      const range = document.createRange();
      range.selectNodeContents(quote);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      button.textContent = "Text selected. Use Copy.";
    }
    timer = setTimeout(() => { button.textContent = "Copy prompt"; }, 3500);
  });
  quote.previousElementSibling.append(button);
}
