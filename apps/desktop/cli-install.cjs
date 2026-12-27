const { promises: fs, constants } = require("node:fs");
const { basename, dirname, isAbsolute, join, resolve } = require("node:path");

function commands({ home, source, env, platform = process.platform }) {
  const local = join(home, ".local", "bin");
  const target = join(local, "pilsner");
  const writable = ["linux", "darwin"].includes(platform) && isAbsolute(source ?? "") && isAbsolute(home);
  let operation = Promise.resolve();

  async function localIsOwned() {
    try {
      const [realHome, realLocal] = await Promise.all([fs.realpath(home), fs.realpath(local)]);
      return realLocal === join(realHome, ".local", "bin");
    } catch (error) { if (error.code === "ENOENT") return false; throw error; }
  }

  async function owned() {
    if (!writable || !await localIsOwned()) return false;
    try { return resolve(dirname(target), await fs.readlink(target)) === source; }
    catch (error) { if (["ENOENT", "EINVAL"].includes(error.code)) return false; throw error; }
  }

  async function status() {
    return { installed: await owned() && await fs.access(source, constants.X_OK).then(() => true, () => false) };
  }

  async function shellPath() {
    if ((env.PATH ?? "").split(":").includes(local)) return;
    const name = basename(env.SHELL ?? "");
    const shell = {
      bash: [platform === "darwin" ? ".bash_profile" : ".bashrc", 'export PATH="$HOME/.local/bin:$PATH"'],
      zsh: [".zshrc", 'export PATH="$HOME/.local/bin:$PATH"'],
      fish: [".config/fish/config.fish", 'fish_add_path "$HOME/.local/bin"'],
    }[name];
    if (!shell) return;
    const file = join(home, shell[0]);
    await fs.mkdir(dirname(file), { recursive: true });
    const parent = await fs.realpath(dirname(file));
    const root = await fs.realpath(home);
    if (parent !== root && !parent.startsWith(root + "/")) return;
    let handle;
    try {
      handle = await fs.open(file, constants.O_CREAT | constants.O_RDWR | constants.O_APPEND | constants.O_NOFOLLOW, 0o600);
      const metadata = await handle.stat();
      if (!metadata.isFile() || metadata.size > 256 * 1024) return;
      const content = await handle.readFile("utf8");
      if (content.split("\n").some(line => !line.trimStart().startsWith("#") && line.includes(".local/bin"))) return;
      await handle.appendFile("\n# Added by Pilsner\n" + shell[1] + "\n", "utf8");
    } catch (error) {
      if (!["EACCES", "EPERM", "ELOOP", "EISDIR"].includes(error.code)) throw error;
    } finally {
      await handle?.close();
    }
  }

  function serialize(call) {
    const result = operation.then(call);
    operation = result.catch(() => {});
    return result;
  }

  return {
    get_cli_install_status: status,
    install_cli: () => serialize(async () => {
      if (!writable) throw new Error("Installing the command requires a bundled Pilsner executable.");
      await fs.access(source, constants.X_OK);
      await fs.mkdir(local, { recursive: true });
      if (!await localIsOwned()) throw new Error("Choose a local command directory inside your home.");
      if (!await owned()) {
        try { await fs.symlink(source, target); }
        catch (error) {
          if (error.code === "EEXIST") throw new Error("A different pilsner command is already installed in ~/.local/bin.");
          throw error;
        }
      }
      await shellPath();
      return status();
    }),
    uninstall_cli: () => serialize(async () => {
      if (await owned()) await fs.unlink(target);
      return status();
    }),
  };
}

module.exports = { commands };
