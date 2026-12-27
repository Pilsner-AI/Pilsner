# Pi conversation rewind, candidate 231

`WEB-B98022F22413` passed in Chromium with the real Pi 0.73.1 CLI and
the Rust host. The browser rewound the first turn to an empty branch, then
rewound a later turn that had made a real Write tool call. The file remained
unchanged, as required by the pinned conversation-only scenario. The next
model request included the retained prompt and omitted both retired prompts.
The OpenCode conversation and file rewind ran alongside Pi in the same batch:
two passed, no retries or skips.

The executable came from the public npm package
`@mariozechner/pi-coding-agent@0.73.1`, integrity
`sha512-gXQh3SaZmWTfVMc4Ao5+LGbVeKvzyO7tolok0nLsZgq9nGjZx/EEU3NM8C+qUnB4Nvs2rswG5qOVgLzQkq0fHQ==`.
The provider used a disposable account directory and checkout inside the
offline launcher, with a deterministic loopback completion endpoint and no
real credentials or external inference.

Nonempty forks must reopen with matching saved history in the configured
account. A separate vendor experiment confirmed that Pi can report a new
empty history while its proposed session file does not exist. The host
records that rewind and resumes with a fresh Pi session on the next prompt.
The storage test verifies the empty binding survives reopening the database
and that replaying the receipt does not rewind again. Pi does not advertise
file restoration.

Evidence under `/srv/meshify/.meshify-work/build/pilsner/evidence/web-231`:
`pi-browser-verified.log`, `pi-browser-verified.json`, `pi-storage.log`,
`pi-typecheck-final.log`, `pi-native-empty.log`, and `pi-pack.json`.
