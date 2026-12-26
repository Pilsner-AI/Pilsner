# Standalone host logging

The standalone Rust worker reads logging settings from its selected Pilsner home at startup. The default is JSON on stderr and in `logs/daemon.log`, both at `info`. Console can use `pretty` or `json`; the file is always newline-delimited JSON. Each sink filters the same fixed set of operational events. Lowering a threshold to `trace` never enables provider output, tracing spans, raw errors, requests, or arbitrary fields. Only numeric counts for the two recovery warnings can be added to a record.

Example `config.json` section:

```json
{
  "log": {
    "level": "info",
    "console": { "format": "pretty", "level": "warn" },
    "file": {
      "level": "info",
      "path": "logs/operations/daemon.jsonl",
      "rotate": { "maxSize": "10 MiB", "maxFiles": 5 }
    }
  }
}
```

| Saved setting | Process override | Ledger row |
| --- | --- | --- |
| `log.level` | `PILSNER_LOG_LEVEL` or `PILSNER_LOG` | CONFIG-E1F35DDEAC4D |
| `log.format` | `PILSNER_LOG_FORMAT` | CONFIG-38A387C3CF4C |
| `log.console.level` | `PILSNER_LOG_CONSOLE_LEVEL` | CONFIG-89DE9A354D80 |
| `log.console.format` | `PILSNER_LOG_CONSOLE_FORMAT` | CONFIG-38A387C3CF4C |
| `log.file.level` | `PILSNER_LOG_FILE_LEVEL` | CONFIG-FBD5CB817719 |
| `log.file.path` | `PILSNER_LOG_FILE_PATH` | CONFIG-1D8D89C4DA9C |
| `log.file.rotate.maxSize` | `PILSNER_LOG_FILE_ROTATE_SIZE` | CONFIG-10BE131CAF4E |
| `log.file.rotate.maxFiles` | `PILSNER_LOG_FILE_ROTATE_COUNT` | CONFIG-7B2FAF9C7DCE |

A sink-specific environment override wins over the saved value for that sink. The global pair supplies a fallback where neither is set. `PILSNER_LOG_LEVEL` wins over `PILSNER_LOG`. Levels are `trace`, `debug`, `info`, `warn`, `error`, `fatal`, and Pilsner's `silent`. Environment levels and formats accept surrounding whitespace and case differences. Invalid nonempty values fail launch without echoing the value. Live settings never inherit `PASEO_LOG*` or `RUST_LOG`. Changes to saved logging settings are reported as requiring restart.

On Unix, file paths must resolve inside the selected home's private `logs` directory. A relative path may start with `logs/` or be relative to that directory. Symlinks, hardlinks, traversal, and nonprivate archive entries are refused. The worker owns the file and writes it with mode `0600`. Rotation uses complete records and retains at most `maxFiles` archives in addition to the current file; `.1` is newest. The size range is 256 bytes to 1 GiB, with binary size multipliers and a 10 MiB default. The archive count is 1 to 100 and defaults to 5. Other platforms have console diagnostics only.

The reference is Paseo `78ce8ef31e010c3aaa8045b946b644d2a57e6db1`: `public-docs/configuration.md`, `packages/server/src/server/persisted-config.ts`, `config.ts` and `logger.ts`. The logging row CONFIG-0B4ACE5D1222 includes the sink configuration and redaction checks. Pilsner deliberately narrows path permissions and event contents. The pinned upstream implementation establishes the settings and level/format precedence; this evidence does not claim upstream rotation behavior or legacy env import.

In the isolated SSD worktree with loopback-only networking, `cargo test --locked -p pilsner-daemon --lib log` passed all seven selected tests and `cargo build --locked -p pilsner-cli` succeeded. The following journeys passed against that binary:

- `tests/host_logging_journey.py`: effective-path reporting, restart-required settings, symlink refusal without stopping the live worker, bounded JSON rotation and retention, private file permissions, foreground console formatting, and environment isolation.
- `tests/daemon_lifecycle_cli_journey.py`, `tests/daemon_status_cli_journey.py`, and `tests/onboard_cli_journey.py`: default logging path, safe lifecycle, status and onboarding behavior.
