const { execFile } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const { basename, isAbsolute } = require("node:path");
const { promisify } = require("node:util");
const execute = promisify(execFile);

async function withLoginPath(env, platform = process.platform) {
  const shell = env.SHELL ?? "";
  const name = basename(shell);
  if (!["linux", "darwin"].includes(platform) || !isAbsolute(shell) || !["bash", "zsh", "fish"].includes(name)) return env;
  const marker = "PILSNER_PATH_" + randomBytes(12).toString("hex");
  const command = name === "fish"
    ? `printf '%s\\n' '${marker}'; string join ':' -- $PATH; printf '%s\\n' '${marker}'`
    : `printf '%s\\n%s\\n%s\\n' '${marker}' "$PATH" '${marker}'`;
  try {
    const { stdout } = await execute(shell, ["-i", "-l", "-c", command], {
      env, timeout: 1500, killSignal: "SIGKILL", maxBuffer: 16 * 1024, encoding: "utf8",
    });
    const sections = stdout.split(marker + "\n");
    if (sections.length !== 3) return env;
    const path = sections[1].trimEnd();
    if (path.length > 8192 || /[\x00-\x1f\x7f]/.test(path)) return env;
    const dirs = path.split(":").filter(isAbsolute);
    return dirs.length ? { ...env, PATH: [...new Set(dirs)].join(":") } : env;
  } catch { return env; }
}

module.exports = { withLoginPath };
