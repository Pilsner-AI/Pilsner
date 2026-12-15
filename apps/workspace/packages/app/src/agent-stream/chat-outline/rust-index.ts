import {
  nextWorkspaceModelId,
  type WorkspaceEngine,
} from "@/runtime/workspace-engine";
import { resolveActivePromptSeq, type ChatOutlinePrompt } from "./model";

const MIN_PROMPTS = 1_024;

export class ChatOutlineIndex {
  private readonly id = nextWorkspaceModelId();
  private engine: WorkspaceEngine | undefined;
  private interval: { from: number; until: number; seq: number | null } | undefined;

  constructor(private readonly prompts: readonly ChatOutlinePrompt[], engine?: WorkspaceEngine) {
    if (prompts.length >= MIN_PROMPTS && engine?.({
      kind: "outline_install",
      id: this.id,
      seqs: prompts.map(({ seq }) => seq),
    }) === true) {
      this.engine = engine;
    }
  }

  at(anchor: number | null): number | null {
    if (anchor === null) return null;
    if (this.interval && anchor >= this.interval.from && anchor < this.interval.until) {
      return this.interval.seq;
    }
    if (this.engine && Number.isSafeInteger(anchor) && anchor >= 0) {
      const reply = this.engine<unknown>({ kind: "outline_at", id: this.id, anchor });
      if (Array.isArray(reply) && reply.length === 1) {
        const [index] = reply;
        if (index === null) {
          this.interval = { from: -Infinity, until: this.prompts[0]!.seq, seq: null };
          return null;
        }
        if (Number.isInteger(index) && index >= 0 && index < this.prompts.length) {
          const seq = this.prompts[index]!.seq;
          this.interval = { from: seq, until: this.prompts[index + 1]?.seq ?? Infinity, seq };
          return seq;
        }
      }
      this.dispose();
    }
    return resolveActivePromptSeq(this.prompts, anchor);
  }

  dispose() {
    this.engine?.({ kind: "release", id: this.id });
    this.engine = undefined;
    this.interval = undefined;
  }
}
