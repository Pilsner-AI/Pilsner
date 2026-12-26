import readline from "node:readline";
import { randomUUID } from "node:crypto";
import { execFile } from "node:child_process";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const fixtureSendPrefix = "Fixture send: ";
const callbacks = new Map();

async function fixtureQuestion(params, turnId) {
  const id = randomUUID();
  const answer = new Promise((resolve) => callbacks.set(id, resolve));
  send({
    id,
    method: "item/tool/requestUserInput",
    params: {
      threadId: params.threadId,
      turnId,
      itemId: randomUUID(),
      questions: [
        { id: "repository", header: "Repository", question: "What is the GitHub private repo URL to push to?" },
        { id: "commit", header: "Commit", question: "What should the first commit message be?" },
      ],
    },
  });
  const response = await answer;
  if (!response?.answers?.repository?.answers?.length || !response?.answers?.commit?.answers?.length) {
    throw new Error("Expected two fixture answers");
  }
  return "Both fixture answers received.";
}

async function fixtureReply(params) {
  const input = params.input?.find((item) => item.type === "text")?.text;
  const cli = process.env.FIXTURE_PILSNER_CLI;
  if (!cli || !input?.startsWith(fixtureSendPrefix)) return "Ready to work on this project.";
  const { target, message } = JSON.parse(input.slice(fixtureSendPrefix.length));
  if (
    !process.env.PILSNER_AGENT_ID ||
    !process.env.PILSNER_WORKSPACE_ID ||
    !process.env.PILSNER_HOME ||
    !process.env.PILSNER_AGENT_SERVER_ID ||
    typeof target !== "string" ||
    !/^[A-Za-z0-9_-]{1,120}$/.test(target) ||
    typeof message !== "string" ||
    message.length > 10_000
  ) {
    throw new Error("Missing a local fixture agent scope or valid recipient.");
  }
  // The daemon supplies the sender in the provider's launch scope.
  await execFileAsync(cli, ["agent", "send", target, "--prompt", message, "--no-wait"], {
    timeout: 10_000,
  });
  return "Fixture message sent.";
}

const fast = { id: "priority", name: "Fast", description: "Faster processing, increased usage" };
const ultra = {
  id: "ultrafast",
  name: "Ultrafast",
  description: "Lowest latency, increased usage",
};
const models = [
  { id: "gpt-6.1-sol", displayName: "GPT-6.1 Sol", isDefault: true, serviceTiers: [fast, ultra] },
  { id: "gpt-6-sol", displayName: "GPT-6 Sol", serviceTiers: [fast] },
].map((model) =>
  Object.assign(model, {
    model: model.id,
    defaultReasoningEffort: "medium",
    supportedReasoningEfforts: [{ reasoningEffort: "medium", description: "Medium" }],
  }),
);

function send(message) {
  process.stdout.write(JSON.stringify(message) + "\n");
}
function respond(method, params) {
  switch (method) {
    case "initialize":
      return { userAgent: "codex/0.159.0" };
    case "model/list":
      return { data: models };
    case "config/read":
      return { config: { model: models[0].id, model_reasoning_effort: "medium" } };
    case "collaborationMode/list":
      return { data: [] };
    case "skills/list":
      return { data: [] };
    case "thread/list":
    case "thread/loaded/list":
      return { data: [] };
    case "thread/start":
      return { thread: { id: randomUUID() }, model: params.model };
    case "thread/resume":
      return { thread: { id: params.threadId } };
    case "thread/read":
      return { thread: { id: params.threadId, turns: [] } };
    case "turn/start": {
      const turnId = randomUUID();
      setTimeout(async () => {
        send({
          method: "turn/started",
          params: { threadId: params.threadId, turn: { id: turnId } },
        });
        try {
          const prompt = params.input?.find((item) => item.type === "text")?.text;
          const text =
            process.env.FIXTURE_CODEX_QUESTIONS === "1" &&
            prompt === "Emit synthetic questions: two free-write questions."
              ? await fixtureQuestion(params, turnId)
              : await fixtureReply(params);
          send({
            method: "item/completed",
            params: {
              threadId: params.threadId,
              turnId,
              item: {
                id: randomUUID(),
                type: "agentMessage",
                text,
              },
            },
          });
          send({
            method: "turn/completed",
            params: { threadId: params.threadId, turn: { id: turnId, status: "completed" } },
          });
        } catch {
          send({
            method: "turn/completed",
            params: { threadId: params.threadId, turn: { id: turnId, status: "failed" } },
          });
        }
      }, 50);
      return { turn: { id: turnId } };
    }
    default:
      throw new Error(`Unsupported Codex fixture request: ${method}`);
  }
}

if (process.argv.includes("--version")) {
  console.log("codex-cli 0.159.0");
} else {
  readline.createInterface({ input: process.stdin }).on("line", (line) => {
    const request = JSON.parse(line);
    if (request.id === undefined) return;
    const callback = callbacks.get(request.id);
    if (callback && !request.method) {
      callbacks.delete(request.id);
      callback(request.result);
      return;
    }
    try {
      send({ id: request.id, result: respond(request.method, request.params ?? {}) });
    } catch (error) {
      send({ id: request.id, error: { code: -32601, message: error.message } });
    }
  });
}
