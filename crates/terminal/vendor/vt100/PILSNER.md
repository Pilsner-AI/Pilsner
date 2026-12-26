# Terminal parser provenance

This is the source of the MIT-licensed vt100 0.18.1 crate, upstream revision
fb0f54ec7222f4805f33cd3ca530229e0a0fe6ad, crates.io archive SHA-256
eb05cdd19ae8707bf6a0a269972c07e6358103a7079faec749dec318a5b3dc23.
Keep LICENSE and the root NOTICE with distributions. The private parser
grid has no public hook for joining a positive-width scalar to the previous
cell. Both the terminal worker and snapshot reader must use this same copy.

Pilsner changes: local dependency only, remove upstream-only test dependencies,
use the workspace Rust minimum, add grapheme state and tables, change cell
storage and wrapping in cell.rs, screen.rs and row.rs, and reset joining on
controls in perform.rs. Single-cell contents are bounded to 63 UTF-8 bytes.
The 14-byte inline buffer keeps small cells allocation-free.

From the repository root after npm ci in apps/workspace, run
`node apps/workspace/scripts/generate-terminal-graphemes.mjs --check`.
Omit --check to regenerate from the locked @xterm/addon-unicode-graphemes.
The generator derives the width, break state and join flag for every scalar
under each predecessor state. The checked-in table builds without JavaScript.
Run `cargo test --locked -p pilsner-terminal --test graphemes` and the
Android terminal rendering suite before updating either dependency.
