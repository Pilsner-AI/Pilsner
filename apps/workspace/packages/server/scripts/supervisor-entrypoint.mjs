import { spawn } from "node:child_process";

const binary = process.env.PILSNER_E2E_BINARY;
const home = process.env.PASEO_HOME ?? process.env.PILSNER_HOME;
if (!binary || !home) {
  throw new Error(
    "PILSNER_E2E_BINARY and PASEO_HOME are required for the Rust E2E supervisor"
  );
}

const args = ["daemon", "background-worker", "--home", home];
if (process.env.PASEO_LISTEN) args.push("--listen", process.env.PASEO_LISTEN);
const child = spawn(binary, args, {
  cwd: process.cwd(),
  env: { ...process.env, PILSNER_HOME: home },
  stdio: "inherit",
});
process.once("SIGTERM", () => child.kill("SIGTERM"));
process.once("SIGINT", () => child.kill("SIGINT"));

const result = await new Promise((resolve) => {
  child.once("error", (error) => {
    console.error(error);
    resolve({ code: 1, signal: null });
  });
  child.once("exit", (code, signal) => resolve({ code, signal }));
});
if (result.signal) process.kill(process.pid, result.signal);
process.exit(result.code ?? 1);
