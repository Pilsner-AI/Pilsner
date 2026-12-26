# CLI selection, recovery and terminal wire checks

The integrated Rust host and CLI used disposable homes and loopback services.
The evidence directory is `/srv/meshify/.meshify-work/build/pilsner/evidence`.

- `identity-replacement-156.log`: updating a connection with a fresh
  invitation checks the existing identity, relay and scope. An explicit
  `--replace-identity` accepts a different, unregistered host with the same
  scope. Disabled registrations, bound callers and collisions were refused.
  Label and metadata survive. The previous host grant is not automatically
  revoked. The fixture used a real relay and temporary host identities.
- `cli-156-pinned-flags.log`: workspace and worktree `--force` preserved
  staged, unstaged and untracked changes through retirement, collision,
  restart and restoration. Onboarding exercised `--voice` selection,
  the terminal prompt, disabling and re-enabling and hostname checks.
- `host-156-integrated.log`, terminal step: both frozen client schemas
  accepted keyboard input, mouse, palette and resize messages. A real PTY
  handled the input and control traffic. The browser results are separate
  in [the terminal report](browser-terminal-20261226.md).
