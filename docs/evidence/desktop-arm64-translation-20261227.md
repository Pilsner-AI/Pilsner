# Desktop ARM64 translation detection

The desktop system detector was verified with four isolated unit cases:

- non-macOS platforms never probe `sysctl`;
- Electron's positive `runningUnderARM64Translation` result is trusted;
- macOS falls back to `sysctl.proc_translated` with the bounded command;
- missing `sysctl` support safely reports no translation.

Command:

```bash
npx vitest run src/system/arm64-translation.test.ts src/features/editor-targets/registry.test.ts
```

Result: 2 test files passed, 32 tests passed.
