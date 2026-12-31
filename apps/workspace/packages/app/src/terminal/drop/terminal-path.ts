// Bundled into the terminal WebView as well as the app: keep this module dependency-free.
const WINDOWS_PATH = /^(?:[A-Za-z]:[\\/]|\\\\)/;
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f-\u009f]/;
const WINDOWS_SHELL_SYNTAX = /["'%!$`^&|<>()]/;

/** Quotes one literal path, or refuses it when the input could be interpreted by the shell. */
export function prepareTerminalPath(path: string): string | null {
  if (!path || CONTROL_CHARACTERS.test(path)) return null;
  if (WINDOWS_PATH.test(path)) {
    // CMD and PowerShell disagree on expansion inside quotes. Require a portable path.
    if (WINDOWS_SHELL_SYNTAX.test(path)) return null;
    return path.includes(" ") ? '"' + path + '"' : path;
  }
  // End the quoted word briefly to produce a literal apostrophe, then continue it.
  return "'" + path.replace(/'/g, "'\"'\"'") + "'";
}
