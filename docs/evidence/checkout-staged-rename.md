# Recoverable staged rename discard

Changes previews both literal paths before the user can discard a
rename. If Git saves the recovery stash but cannot reset a staged
deletion, the host verifies the exact backup, original HEAD, index
state, and current selected bytes before restoring only those paths.
The incomplete selection remains a refusal and unrelated unstaged
edits are retained.

The isolated wire journey verified both one-path refusals, the original
and edited destination bytes in the recovery stash, and unrelated file
retention. Five focused Chromium cases passed, including the two-path
confirmation and staged rename restore. Strict workspace Clippy passed.
See `rename-discard-wire-final.log`, `rename-discard-browser.json` and
`rename-discard-clippy.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
The complete Changes spec remains open for its other cases.
