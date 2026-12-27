// Local Claude wire fixture. It emits a turn result or a pending question and never runs tools.
import { createInterface } from "node:readline";

const session = "fe7c4f00-391f-419b-8e80-32e09e15622c";
const write = (frame) => console.log(JSON.stringify(frame));
const input = createInterface({ input: process.stdin });
for await (const line of input) {
  const message = JSON.parse(line);
  if (message.type === "control_request" && message.request?.subtype === "initialize") {
    write({
      type: "control_response",
      response: { subtype: "success", request_id: message.request_id, response: {} },
    });
    continue;
  }
  if (message.type !== "user") continue;
  const content = message.message.content;
  const prompt = typeof content === "string" ? content : content[0]?.text;
  write({ type: "system", subtype: "init", session_id: session });
  if (prompt === "Emit synthetic questions.") {
    write({
      type: "control_request",
      request_id: "sidebar-question",
      request: {
        subtype: "can_use_tool",
        tool_name: "AskUserQuestion",
        tool_use_id: "sidebar-question-tool",
        input: {
          questions: [{
            question: "Which synthetic option?",
            header: "Fixture",
            options: [{ label: "First", description: "First option" }, { label: "Second", description: "Second option" }],
            multiSelect: false,
          }],
        },
      },
    });
    continue;
  }
  const failed = prompt === "Emit a synthetic turn failure.";
  if (failed && process.env.PILSNER_FIXTURE_FORK_PARTIAL_REPLY === "1") {
    write({
      type: "stream_event",
      session_id: session,
      event: {
        type: "content_block_delta",
        index: 0,
        delta: { type: "text_delta", text: "Partial synthetic reply before failure" },
      },
    });
  }
  write({
    type: "result",
    subtype: failed ? "error_during_execution" : "success",
    is_error: failed,
    session_id: session,
    duration_ms: 1,
    duration_api_ms: 1,
    num_turns: 1,
    result: failed ? "Synthetic turn failed" : "Synthetic turn settled",
  });
}
