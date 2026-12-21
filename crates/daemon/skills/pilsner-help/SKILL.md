---
name: pilsner-help
description: Explain a Pilsner command or diagnose a Pilsner host, workspace or agent that appears disconnected, stalled or missing.
---

Check `pilsner --help` and the relevant subcommand's help for the installed
version. Inspect `pilsner daemon status` in the selected home. Compare the
host and workspace IDs before treating two different views as inconsistent.
Use `pilsner agent inspect AGENT_ID` for a known agent. List results can
exclude archived records or background workspaces.

Distinguish a stopped host, a saved agent with no running provider, an
active turn, a pending permission and a held prompt. A wait timeout does
not stop the provider. Reopening a tab does not authorize resending a
prompt. If the host reports an unknown external outcome, explain what
record to inspect before choosing an action. Keep enrollment tokens and
private configuration out of diagnostics shared with others.
