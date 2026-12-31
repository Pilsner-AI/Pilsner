# Pilsner™

<p align="center">
  <img src="docs/images/pilsner-logo-horizontal-duo.svg" width="320" alt="Pilsner" />
</p>

<p align="center"><strong>Agent work, with a real workspace.</strong><br />
Run coding agents on your machines, keep every change reviewable, and return to
the same durable timeline from desktop, browser, mobile, or the CLI.</p>

<p align="center">
  <a href="https://pilsner.app">Website</a> ·
  <a href="https://pilsner.app/docs">Docs</a> ·
  <a href="https://pilsner.app/download">Download</a> ·
  <a href="https://github.com/Pilsner-AI/Pilsner/releases">Releases</a> ·
  <a href="https://x.com/pilsner_ai">X / @pilsner_ai</a>
</p>

<p align="center">
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/engine-Rust--first-b7410e?logo=rust&logoColor=white" alt="Rust-first engine" /></a>
  <a href="https://pilsner.app/self-hosting"><img src="https://img.shields.io/badge/deployment-self--hosted-2f6f62" alt="Self-hosted deployment" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-FSL--1.1--ALv2-c9922e" alt="FSL 1.1 ALv2 license" /></a>
</p>

![Pilsner workspace with agents, changes, and terminal](docs/images/product-home.png)

Pilsner is a self-hosted development environment for people who work with
coding agents every day. The host owns execution and persistence; clients are
fast views into the same recoverable work.

> **[Download beta 4 for Linux x86-64 or ARM64](https://github.com/Pilsner-AI/Pilsner/releases/tag/v0.2.0-beta.4)** · Both archives include the browser workspace and require glibc 2.39 or newer. [Open your first workspace](https://pilsner.app/docs#local).

## What makes it different

| | |
| --- | --- |
| **Durable by default** | SQLite-backed timelines, operation receipts, recovery, and replay-safe retries keep accepted work explainable. |
| **Your providers, your machines** | Use Codex, Claude Code, OpenCode, Pi, ACP, and other supported harnesses with the subscriptions you already have. |
| **Parallel Git work** | Give each agent an isolated workspace, compare changes, review diffs, and archive or restore completed work without losing context. |
| **One host, many surfaces** | Continue from desktop, browser, mobile, CLI, or SDK while the Rust host remains authoritative. |
| **Self-hosted connectivity** | Use direct, SSH, VPN, or a self-hosted relay. Add Hub triggers and schedules on infrastructure you control. |
| **No lock-in on history** | Import Paseo, T3 Code, native provider sessions, or portable JSON/JSONL transcripts without modifying the source installation. |

## See it in action

<table>
  <tr>
    <td><img src="docs/images/codex-plan-review.png" alt="Reviewing an agent plan and changes" /></td>
    <td><img src="docs/images/product-home-mobile.png" alt="Pilsner on a mobile screen" /></td>
  </tr>
</table>

## Build from source

For the CLI, you need Rust, Git, a C compiler, and OpenSSL development files.
The [Linux downloads](https://pilsner.app/download) include the compiled host and browser app.

```bash
git clone https://github.com/Pilsner-AI/Pilsner.git
cd Pilsner
cargo build --locked --workspace
export PATH="$PWD/target/debug:$PATH"

pilsner onboard
pilsner workspace create /absolute/path/to/a/project
pilsner provider list
pilsner run --provider codex --workspace WORKSPACE_ID "Summarize this repository"
```

The default host uses `~/.pilsner` and listens on `127.0.0.1:7878`. Set
`PILSNER_HOME` or pass `--home` when you need an isolated installation. Use
`--format json` or `--json` for scripts, and reuse `--key` when retrying an
operation whose acknowledgement was lost.

## Bring your harness

| Source | Starting point |
| --- | --- |
| Paseo | `pilsner import paseo --source ~/.paseo` |
| T3 Code | `pilsner agent import THREAD_ID --provider t3code --source ~/.t3code` |
| Codex | `pilsner agent sessions --provider codex` |
| OpenCode | `pilsner agent sessions --provider opencode --cwd PATH` |
| Claude Code, Pi, Oh My Pi, ACP, Copilot, Muse | `pilsner agent import SESSION --provider PROVIDER --source /path/to/export.jsonl` |
| Any compatible tool | Export JSON/JSONL messages with `role` and `content`, then use the portable importer. |

Imports are staged and validated before publication. Source files stay in place;
credentials, running processes, plugins, and unverified runtime handles are
not copied automatically. See the [import guide](docs/imports.md).

## Architecture at a glance

```text
Desktop / Browser / Mobile / CLI / SDK
                    |
              Rust client engine
                    |
        Authenticated host and protocol
                    |
 SQLite | providers | Git | terminals | Hub | relay | automation
```

Rust owns process supervision, persistence, protocol validation, projections,
Git and file operations, terminal workers, Hub services, and native bindings.
React Native, Expo, and Electron provide platform presentation where they are
the right fit.

## Go deeper

| Need | Read |
| --- | --- |
| System design | [Architecture](docs/architecture.md) |
| CLI reference | [CLI guide](docs/cli.md) |
| Import and migration details | [Imports](docs/imports.md) · [Migration](crates/migration/README.md) |
| Recovery and data safety | [Recovery](docs/recovery.md) · [Data model](docs/data-model.md) |
| Self-hosted services | [Hub](crates/hub/README.md) · [Relay](crates/relay/README.md) |
| Enterprise capabilities | [Enterprise](docs/enterprise.md) |
| Release and packaging | [Release guide](docs/release.md) |
| Product docs and downloads | [pilsner.app](https://pilsner.app) |

## Project status

Pilsner is in public beta. The core workflow is usable today, while
cross-platform packaging, additional provider journeys, and production
qualification continue. The project ships one product and one release stream;
Enterprise features are unlocked by licensing rather than a separate fork.

## License

Original Pilsner code is licensed under [FSL-1.1-ALv2](LICENSE). Inherited
Paseo code and other components retain their applicable licenses and notices;
see [NOTICE](NOTICE) and [licensing notes](docs/licensing.md).

Pilsner is a trademark of MCP Capital LLC.
