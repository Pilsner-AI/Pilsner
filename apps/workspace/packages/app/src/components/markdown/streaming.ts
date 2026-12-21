// Modified for Pilsner: scan new fence lines through the shared Rust engine.
import type { WorkspaceEngine } from "@/runtime/workspace-engine";
import { fromMarkdown } from "mdast-util-from-markdown";
import { gfmTable } from "micromark-extension-gfm-table";
import { gfmTableFromMarkdown } from "mdast-util-gfm-table";
import type { Nodes, Root } from "mdast";
import { findBlockMathSpans } from "./math";

export {
  createStreamingMarkdownStabilizer,
  PENDING_MARKDOWN_LINK,
  stabilizeStreamingMarkdown,
} from "./streaming-stabilize";

export interface StreamingMarkdownSplit {
  /**
   * Closed blocks, which render the same whatever arrives later. Only the last part grows; a part
   * that reached `HEAD_PART_LENGTH` never changes again.
   */
  head: string[];
  /** The last block and the unfinished line. */
  tail: string;
}

// Each completed block re-renders the head part it lands in. Sealing parts at this length keeps
// that work bounded as the reply grows, with a few views for a long reply.
const HEAD_PART_LENGTH = 2000;
const FENCE_THRESHOLD = 2048;
type Fence = { char: string; length: number };

function scanFence(engine: WorkspaceEngine, marker: Fence | null, lines: string): Fence | null {
  if (lines.length > 256 * 1024) return null;
  try {
    const result = engine<Fence | false>({ kind: "markdown_fence", marker, lines });
    if (!result || (result.char !== "`" && result.char !== "~") ||
        !Number.isSafeInteger(result.length) || result.length < 3) return null;
    if (marker) {
      if (result.char !== marker.char || result.length !== marker.length) return null;
    } else {
      // Only retain a marker that matches the complete opening run in this source.
      const opening = /^ {0,3}(`{3,}|~{3,})/.exec(lines)?.[1];
      if (!opening || result.char !== opening[0] || result.length !== opening.length) return null;
    }
    return result;
  } catch {
    return null;
  }
}

export type StreamingMarkdownParser = (completeLines: string) => Root;

const parseBlocks: StreamingMarkdownParser = (completeLines) =>
  fromMarkdown(completeLines, {
    extensions: [gfmTable()],
    mdastExtensions: [gfmTableFromMarkdown()],
  });

// HTML normalization needs the complete enclosing source, so HTML and every block after it
// stay in the tail.
function needsDocumentContext(node: Nodes): boolean {
  if (node.type === "html") return true;
  return "children" in node && node.children.some(needsDocumentContext);
}

// A definition can turn `[label]` anywhere in the message into a link, including in blocks that
// already closed. mdast only creates a reference for a label that is defined.
function hasDefinition(node: Nodes): boolean {
  if (node.type === "definition") return true;
  return "children" in node && node.children.some(hasDefinition);
}

/**
 * Splits one growing message into head parts that stay fixed and a tail that changes with each
 * reveal frame. Create one per streaming message.
 *
 * Only completed lines can close a block, so the boundary moves when a line completes. Blocks
 * before the boundary are closed and need no document context, so each line parses only the
 * source after the boundary, and the work per line stays bounded by the last block. A message with
 * a link definition renders as one document, the way it will when it completes.
 */
export function createStreamingMarkdownSplitter(
  parse: StreamingMarkdownParser = parseBlocks,
  engine?: WorkspaceEngine,
): (text: string) => StreamingMarkdownSplit {
  let completeLines = "";
  let boundary = 0;
  let partStarts = [0];
  let hasDefinitions = false;
  let fence: Fence | null = null;

  function advance(lines: string) {
    if (lines === completeLines) return;
    if (!lines.startsWith(completeLines)) {
      // Not an append: nothing settled so far is known to hold.
      boundary = 0;
      partStarts = [0];
      hasDefinitions = false;
      fence = null;
    }
    const previousLength = completeLines.length;
    completeLines = lines;
    if (hasDefinitions) return;
    const open = lines.slice(boundary);
    // Within one top-level code block no new document boundary can settle.
    // A possible closer falls back to parsing the full open portion.
    if (engine && (fence || (open.length >= FENCE_THRESHOLD && /^ {0,3}(?:`{3}|~{3})/.test(open)))) {
      fence = scanFence(engine, fence, fence ? lines.slice(previousLength) : open);
      if (fence) return;
    }
    const tree = parse(open);
    if (tree.children.some(hasDefinition)) {
      hasDefinitions = true;
      boundary = 0;
      partStarts = [0];
      return;
    }
    const mathSpans = findBlockMathSpans(open);
    let settled = 0;
    for (let index = 0; index < tree.children.length - 1; index++) {
      if (needsDocumentContext(tree.children[index])) break;
      // mdast starts some nodes after their indentation; the next parser needs it too.
      const nextStart = tree.children[index + 1].position!.start.offset!;
      const splitAt = open.lastIndexOf("\n", nextStart - 1) + 1;
      let crossesMath = false;
      let insideUnclosedMath = false;
      for (const span of mathSpans) {
        if (splitAt > span.start && splitAt < span.end) {
          crossesMath = true;
          if (span.end === Number.POSITIVE_INFINITY) insideUnclosedMath = true;
          break;
        }
      }
      if (insideUnclosedMath) break;
      if (!crossesMath) settled = splitAt;
    }
    if (settled === 0) return;
    if (boundary - partStarts[partStarts.length - 1] >= HEAD_PART_LENGTH) partStarts.push(boundary);
    boundary += settled;
  }

  return (text) => {
    advance(text.slice(0, text.lastIndexOf("\n") + 1));
    if (boundary === 0) return { head: [], tail: text };
    const ends = [...partStarts.slice(1), boundary];
    return {
      head: partStarts.map((start, index) => text.slice(start, ends[index])),
      tail: text.slice(boundary),
    };
  };
}
