# Real same-host delegation in Chromium

Chromium ran both cases with no retries, skips, or failures against a Rust
host built at `037f3e4a`. The host and workspace directories were disposable,
the browser used a production export, and the synthetic Codex provider used
the bundled MCP server during a local turn. No browser replies were edited.

- The host supplied the lead and child workspace IDs for the same-workspace,
  same-project sibling workspace, and other project cases. The shell rendered
  no repeated branch or project for the first two. Every painted cross-project
  row had its final real model label, project label and geometry. Opening a
  sibling child selected its actual workspace and agent tab.
- Three independently granted workspaces reported real completion. The lead
  showed waiting and counted down from 3 to 2 to 1 to 0. The archived target
  and a trusted target without a child grant both returned MCP errors; neither
  workspace got an agent.

Artifacts are in `/srv/meshify/.meshify-work/build/pilsner/evidence/web-223`.
`browser-final.json` records both cases, and `rust.log` records the locked
host build. The qualification is local to one host; it does not cover
delegation to a paired host.
