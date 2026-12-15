import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { EditorView } from "@codemirror/view";
import { syntaxTree } from "@codemirror/language";
import { lightHighlightColors } from "@getpaseo/highlight";
import { expect, test, vi } from "vitest";
import { userEvent } from "vitest/browser";
import { createPaneFocusContextValue, PaneFocusProvider } from "@/panels/pane-context";
import { FileHandle } from "../../file/handle";
import { InMemoryFileSession } from "../../file/testing";
import { FileEditorModel } from "./model";
import { FileEditorView } from "./view.web";

test("Vim edits a language-aware source buffer", async () => {
  const filename = "source.ts";
  const files = new InMemoryFileSession();
  files.put(filename, "const value: number = 1;\n");
  const handle = new FileHandle(files, { cwd: "/repo", path: filename }, "/repo/source.ts");
  const model = new FileEditorModel({ file: handle.file });
  handle.setObserving(true);
  await model.reload();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const modes: Array<string | null> = [];
  vi.stubGlobal("React", React);
  try {
    act(() => root.render(
      <PaneFocusProvider value={createPaneFocusContextValue({ isWorkspaceFocused: true, isPaneFocused: true })}>
        <FileEditorView
          model={model}
          filename={filename}
          location={{ path: filename }}
          navigationRevision={0}
          vimEnabled
          theme={{
            colorScheme: "light",
            background: "#fff",
            foreground: "#161616",
            cursor: "#161616",
            foregroundMuted: "#555",
            border: "#bbb",
            selection: "#eee",
            monoFont: "monospace",
            codeFontSize: 14,
            syntax: lightHighlightColors,
          }}
          onCursorChange={() => {}}
          onVimModeChange={(mode) => modes.push(mode)}
          onReady={() => {}}
        />
      </PaneFocusProvider>,
    ));
    await expect.poll(() => host.querySelector(".cm-content")?.textContent).toBe("const value: number = 1;");
    const dom = host.querySelector<HTMLElement>(".cm-editor");
    const editor = dom ? EditorView.findFromDOM(dom) : null;
    if (!editor) throw new Error("Expected a CodeMirror editor");
    expect(syntaxTree(editor.state).toString()).toContain("TypeAnnotation");
    expect(modes).toContain("NORMAL");

    editor.focus();
    await userEvent.keyboard("0ix{Escape}");
    expect(modes).toContain("INSERT");
    expect(modes.at(-1)).toBe("NORMAL");
    expect(model.getSnapshot().content).toBe("xconst value: number = 1;\n");
  } finally {
    act(() => root.unmount());
    model.dispose({ flush: false });
    handle.dispose();
    host.remove();
    vi.unstubAllGlobals();
  }
});
