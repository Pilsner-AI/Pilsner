const { execFile, spawn } = require("node:child_process");
const { isAbsolute, join } = require("node:path");

function executable({ packaged, resources, override, platform = process.platform }) {
  const binary = packaged ? join(resources, "bin", platform === "win32" ? "pilsner.exe" : "pilsner") : override;
  if (typeof binary !== "string" || !isAbsolute(binary) || binary.includes("\0")) {
    throw new Error("Desktop requires an absolute Pilsner executable path.");
  }
  return binary;
}

function argumentsForCli(argv, defaultApp) {
  const input = argv.slice(defaultApp ? 2 : 1);
  while (input.length && /^(?:--no-sandbox$|--ozone-platform=|--inspect=|-psn_)/.test(input[0])) input.shift();
  return input[0] === "--pilsner-cli" ? input.slice(1) : null;
}

function runCli(binary, args, flags = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(binary, args, { shell: false, stdio: "inherit", windowsHide: true, ...flags });
    child.once("error", reject);
    child.once("exit", code => resolve(code ?? 1));
  });
}

function daemonStatusReader({ binary, home, env }) {
  let pending;
  return () => {
    if (!pending) {
      pending = new Promise((resolve, reject) => {
        execFile(binary, ["--home", home, "daemon", "status"], {
          env, encoding: "utf8", timeout: 5000, killSignal: "SIGKILL",
          maxBuffer: 16384, windowsHide: true,
        }, (error, stdout) => {
          if (error || !stdout.trim()) reject(new Error("Local daemon status is unavailable."));
          else resolve(stdout.trimEnd());
        });
      }).finally(() => { pending = null; });
    }
    return pending;
  };
}

module.exports = { executable, argumentsForCli, runCli, daemonStatusReader };
