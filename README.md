# Pilsner™

<p align="center">
  <img src="docs/images/pilsner-logo-horizontal-duo.svg" width="320" alt="Pilsner" />
</p>

<p align="center"><strong>Direct coding agent swarms from one workspace.</strong><br />
Give tasks their own Git worktrees, review diffs and test results,<br />
and pick up the same work from another device.</p>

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

[**Download Pilsner for Linux**](https://pilsner.app/download) · [Try the browser demo](https://pilsner.app/#workspace) · [First workspace guide](https://pilsner.app/docs#local)

## Open your first workspace

Both Linux archives (x86-64 and ARM64) include the browser app and require glibc 2.39 or newer. Connect to an existing Pilsner host or [start one on your machine](https://pilsner.app/docs#start-linux-host).

1. Open the host in your browser. Choose **Direct connection**, enter the host, port and password, then select **Connect**.
2. Choose **Add project** → **Existing**, select your Git checkout and choose **Open project**.
3. In **New workspace**, use **Project directory** to work in place or **New worktree** to isolate a task. Leave the prompt empty and choose **Create** to explore first.
4. Open **Agent** to choose a model, **Diff** to review changes, or **Terminal** to run your own checks.

Your host runs the tools and keeps the history. Use **Settings** → **Providers** to check which tools are available. To bring in existing work, start with **Import session** on the new workspace screen. [See supported imports](docs/imports.md), including Paseo and T3 Code.

<table>
  <tr>
    <td><img src="docs/images/codex-plan-review.png" alt="Reviewing an agent plan and changes" /></td>
    <td><img src="docs/images/product-home-mobile.png" alt="Pilsner on a mobile screen" /></td>
  </tr>
</table>

<details>
<summary>Terminal alternative: build the CLI from source</summary>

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

</details>

## Guides

[Direct a swarm](docs/swarms.md) · [Run an experiment](docs/research.md) · [Parallel worktrees](https://pilsner.app/guides/parallel-worktrees) · [Remote access](https://pilsner.app/guides/remote-development) · [Terminals and scripts](docs/terminal-scripts.md) · [Recovery](docs/recovery.md) · [CLI reference](docs/cli.md) · [Architecture](docs/architecture.md)

Run the public beta locally without an account or license. An Enterprise license unlocks organization controls in the same installation. [Enroll your host and apply a policy](docs/enterprise-setup.md#find-the-console-on-linux).

## License

Original Pilsner code is licensed under [FSL-1.1-ALv2](LICENSE). Inherited
Paseo code and other components retain their applicable licenses and notices;
see [NOTICE](NOTICE) and [licensing notes](docs/licensing.md).

Pilsner is a trademark of MCP Capital LLC.
