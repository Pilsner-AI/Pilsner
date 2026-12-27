const { execFile } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const { basename, isAbsolute } = require("node:path");
const { promisify } = require("node:util");
const execute = promisify(execFile);

const runtime = /^(?:ELECTRON_|NODE_|LD_|DYLD_|APPIMAGE$|APPDIR$|SNAP(?:_|$)|GIO_EXTRA_MODULES$|GTK_PATH$|QT_PLUGIN_PATH$|PYTHONPATH$|PYTHONHOME$|BASH_ENV$|ENV$)/i;
const secret = /(?:^|_)(?:PASSWORD|PASSWD|PASSPHRASE|TOKEN|SECRET|CREDENTIALS?|API_?KEY|PRIVATE_?KEY|COOKIE|AUTHORIZATION)(?:_|$)/i;
const protectedName = /^(?:PILSNER_|PASEO_|HOME$|USER$|LOGNAME$|SHELL$|XDG_|DISPLAY$|WAYLAND_DISPLAY$|DBUS_|TMPDIR$|TMP$|TEMP$|PWD$|OLDPWD$|SHLVL$|_$)/i;
const keyPattern = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/;
const urlSecret = /[a-z][a-z0-9+.-]*:\/\/[^/\s@]+:[^/\s@]+@/i;

function safe(name, value) {
  return keyPattern.test(name) && typeof value === "string" && value.length <= 8192 &&
    !runtime.test(name) && !secret.test(name) && !urlSecret.test(value);
}

async function withLoginEnvironment(env, platform = process.platform) {
  const inherited = Object.fromEntries(Object.entries(env).filter(([name,value]) => safe(name,value)));
  const shell = env.SHELL ?? "";
  const name = basename(shell);
  if (!["linux", "darwin"].includes(platform) || !isAbsolute(shell) || !["bash", "zsh", "fish"].includes(name)) return inherited;
  const marker = "PILSNER_ENV_" + randomBytes(16).toString("hex");
  const command = `printf '%s\\n' '${marker}'; /usr/bin/env -0; printf '%s\\n' '${marker}'`;
  for (const extra of [["-i", "-l", "-c"], ["-l", "-c"]]) {
    try {
      const { stdout } = await execute(shell, [...extra, command], {
        env: inherited, timeout: 1000, killSignal: "SIGKILL", maxBuffer: 256 * 1024, encoding: "utf8",
      });
      const sections = stdout.split(marker + "\n");
      if (sections.length !== 3 || !sections[1].endsWith("\0")) continue;
      const discovered = {};
      for (const entry of sections[1].split("\0")) {
        const separator = entry.indexOf("=");
        if (separator <= 0) continue;
        const key = entry.slice(0,separator), value = entry.slice(separator+1);
        if (!safe(key,value) || protectedName.test(key)) continue;
        if (key === "PATH") {
          if (/[\x00-\x1f\x7f]/.test(value)) continue;
          const dirs = value.split(":").filter(isAbsolute);
          if (dirs.length) discovered.PATH = [...new Set(dirs)].join(":");
        } else if (!/[\x00-\x1f\x7f]/.test(value)) {
          Object.defineProperty(discovered,key,{value,enumerable:true,configurable:true});
        }
      }
      return { ...inherited, ...discovered };
    } catch {}
  }
  return inherited;
}

module.exports = { withLoginEnvironment };
