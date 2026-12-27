import process from "node:process";
import { WebSocket } from "ws";

const [, , metroPortArgument, durationArgument, appId] = process.argv;
const metroPort = Number(metroPortArgument);
const duration = Number(durationArgument);
if (!Number.isInteger(duration) || duration <= 0) {
  throw new Error("Pass a positive Hermes stall duration in milliseconds");
}
const metroOrigin = `http://127.0.0.1:${metroPort}`;
const targets = await fetch(`${metroOrigin}/json/list`).then((response) => response.json());
const target = targets.find((candidate) => candidate.appId === appId);
if (!target) throw new Error(`Missing Hermes target for ${appId}`);

await new Promise((resolve, reject) => {
  const socket = new WebSocket(target.webSocketDebuggerUrl, { origin: metroOrigin });
  let finished = false;
  function finish(error) {
    if (finished) return;
    finished = true;
    clearTimeout(timeout);
    socket.close();
    if (error) reject(error);
    else resolve();
  }
  const timeout = setTimeout(() => finish(new Error("Hermes stall timed out")), duration + 5000);
  socket.on("open", () => {
    socket.send(
      JSON.stringify({
        id: 1,
        method: "Runtime.evaluate",
        params: {
          expression: `(() => { const start = Date.now(); let elapsed; do { elapsed = Date.now() - start; } while (elapsed < ${duration}); return elapsed; })()`,
          returnByValue: true,
        },
      }),
    );
  });
  socket.on("message", (message) => {
    try {
      const response = JSON.parse(message.toString());
      if (response.id !== 1) return;
      const elapsed = response.result?.result?.value;
      if (
        response.error ||
        response.result?.exceptionDetails ||
        !Number.isFinite(elapsed) ||
        elapsed < duration
      ) {
        throw new Error("Hermes debugger did not confirm the requested stall");
      }
      finish();
    } catch (error) {
      finish(error);
    }
  });
  socket.on("error", finish);
  socket.on("close", () => finish(new Error("Hermes debugger disconnected before confirming the stall")));
});
