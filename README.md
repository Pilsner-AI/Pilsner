# Pilsner

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/pilsner-logo-horizontal-duo-dark.svg" />
    <img src="docs/images/pilsner-logo-horizontal-duo.svg" width="320" alt="Pilsner" />
  </picture>
</p>

<p align="center"><strong>Direct coding agent swarms from one workspace.</strong><br />
Give tasks their own Git worktrees, review diffs and test results,<br />
and pick up the same work from another device.</p>

<p align="center">
  <a href="https://pilsner.app">Website</a> ·
  <a href="https://pilsner.app/docs">Docs</a> ·
  <a href="https://github.com/Pilsner-AI/Pilsner/releases">Downloads and release notes</a> ·
  <a href="https://x.com/pilsner_ai">X / @pilsner_ai</a>
</p>

<p align="center">
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/engine-Rust--first-b7410e?logo=rust&logoColor=white" alt="Rust-first engine" /></a>
  <a href="https://pilsner.app/self-hosting"><img src="https://img.shields.io/badge/deployment-self--hosted-2f6f62" alt="Self-hosted deployment" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-FSL--1.1--ALv2-c9922e" alt="FSL 1.1 ALv2 license" /></a>
</p>

![Pilsner’s Changes view with the Atlas search patch and its tests](docs/images/product-home.png)

[**Get Pilsner**](https://github.com/Pilsner-AI/Pilsner/releases) · [Explore the workspace](https://pilsner.app/#workspace) · [First workspace guide](https://pilsner.app/docs#local)

## Open your first workspace

Both Linux archives (x86-64 and ARM64) include the browser app and require glibc 2.39 or newer. Connect to an existing Pilsner host or [start one on your machine](https://pilsner.app/docs#start-linux-host).

1. Open the host in your browser. Choose **Direct connection**, enter the host, port and password, then select **Connect**.
2. Choose **Add project** → **Existing**, select your Git checkout and choose **Open project**.
3. In **New workspace**, use **Project directory** to work in place or **New worktree** to isolate a task. Leave the prompt empty and choose **Create** to explore first.
4. Open **Agent** to choose a model, **Changes** to review the diff, or **Terminal** to run your own checks.

In **Settings** → **Providers**, check the tools on your host. [Find your agent](https://pilsner.app/providers#provider-choices) to see which setup it needs. To bring in a recent conversation, choose **Import session** in **New workspace**. For a Paseo snapshot or a T3 Code database, follow the [import guide](docs/imports.md).

<details>
<summary>Terminal alternative: build the CLI from source</summary>

For the CLI, you need Rust, Git, a C compiler, and OpenSSL development files.
The [Linux downloads](https://github.com/Pilsner-AI/Pilsner/releases) include the compiled host and browser app.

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

[Direct a swarm](docs/swarms.md) · [Hill climbing](https://pilsner.app/experiments) · [Parallel worktrees](https://pilsner.app/guides/parallel-worktrees) · [Remote access](https://pilsner.app/guides/remote-development) · [Terminals and scripts](docs/terminal-scripts.md) · [Recovery](docs/recovery.md) · [CLI reference](docs/cli.md) · [Architecture](docs/architecture.md)

You can work locally without an account. [Using Pilsner at work?](docs/enterprise-setup.md#find-the-console-on-linux)

## License

Original Pilsner code is licensed under [FSL-1.1-ALv2](LICENSE). Inherited
Paseo code and other components retain their applicable licenses and notices;
see [NOTICE](NOTICE) and [licensing notes](docs/licensing.md).
