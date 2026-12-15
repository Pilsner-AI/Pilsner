Call `pilsner_workspaces::execute(root, action, args)` with the daemon-authorized
workspace root and the named arguments below. Actions with no arguments accept
JSON null or an empty object. File and worktree paths are relative to the root.
The dispatcher doesn't grant authority or establish checkout provenance. Set
`trusted` only from validated daemon policy; never forward it from an untrusted
network request.

| Action | Arguments |
| --- | --- |
| `git.status` | none |
| `git.diff` | `{staged?, path?}` |
| `git.branches` | none |
| `git.stage`, `git.unstage` | `{paths}` (nonempty string array) |
| `git.commit` | `{message}` |
| `git.switch` | `{branch}` |
| `worktree.list` | none |
| `worktree.create` | `{path, branch?, reference?, detach?, copy_include?, trusted?}` (`branch` creates a new branch) |
| `worktree.remove` | `{path, force?}` |
| `worktree.copy_include` | `{path, trusted}` (linked worktree only) |
| `file.list` | `{path?}` (the workspace root by default) |
| `file.stat`, `file.read`, `file.remove` | `{path}` |
| `file.write` | `{path, text?, base64?, replace?}` (exactly one content field) |
| `file.mkdir` | `{path, parents?}` |
| `file.rename` | `{from, to}` (destination must not exist) |
| `script.run` | `{program, args?, env?, timeout_secs?, trusted}` |
| `service.start` | `{name, program, args?, env?, allocate_port?, trusted}` |
| `service.stop` | `{name}` |
| `service.list` | none |

This release uses the host Git executable. A daemon-selected external worktree
directory requires separate orchestration; clients cannot specify absolute
paths here. `file.remove` removes files or empty directories. Worktree include
copies never overwrite existing files or follow symlinks, and a candidate must
match the include file and be ignored/untracked in both checkouts. A copy error
does not roll back a Git worktree creation that already committed. Services are
tracked by this process; they are not adopted after daemon restart. Allocating
a port publishes a locally available port as `PORT` for the service to bind; it
does not reserve the socket through process launch.
