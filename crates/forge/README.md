# Pilsner forge client

`ForgeClient::new(Tools, Hosts)` creates a local command adapter. Configure
absolute paths to the authorized tools and the environment they need.
There is no default executable search, environment inheritance, login
prompt, shell, network probe of an unknown host, or mutation retry.

- `parse_remote(url)` recognizes the pinned Paseo cloud hosts for GitHub,
  GitLab, Gitea and Codeberg. `Hosts::insert(remote_host, forge, web_host)`
  adds explicit Enterprise, self-hosted or SSH alias mappings, including
  Forgejo. GitLab nested namespaces are preserved. `discover(cwd)` reads
  only the local origin URL using the configured git.
- `auth_state(repo, cwd)`, `list(repo, cwd, state, limit)`,
  `inspect(repo, cwd, number)` and `current(repo, cwd)` return typed
  facts. `current` matches both local branch and commit against the
  first page of open changes so a same-named fork branch is not selected
  by its name alone. `ChangeRequest` serializes with Paseo-style status,
  branch, checks and review fields.
- `with_writes(true)` permits `edit` (title and body) and `act` (close
  or reopen), with a numeric change request and an explicit repository.
  The separate GitHub pull request operations below require both host
  opt-ins. The bridge never pushes commits or deletes branches. Request
  bodies and metadata changes go over stdin.

GitHub uses `gh api` and `gh pr view`, GitLab uses `glab api` for
merge requests, approvals and pipeline jobs, and the Gitea family uses
`tea api -i` with an operator-bound login alias for the target host.
Gitea-family writes additionally require a caller-selected HTTPS
authority, an absolute curl binary, and a per-host `GiteaWrite` token.
The token is passed on stdin, never in argv. The caller is responsible
for mapping the tea login to the correct configured host and controlling
which principals may invoke writes.

Listings and auxiliary checks are bounded to a single page. The GitHub
check rollup, GitLab pipeline jobs, and Gitea commit statuses report native
facts, with warnings for unavailable optional subresources. The Gitea
adapter does not drill into native Actions jobs. A failed response after a
mutation may mean the provider applied it; inspect before retrying.

Tests use synthetic git, gh, glab, tea and curl executables in temporary
directories and make no network calls. The adapters are based on the
pinned upstream forge contracts in [upstream.md](../../docs/upstream.md).

## Workspace bridge

`ForgeBridge::new(ForgeConfig)` takes a typed, camelCase host configuration:
`git`, `gh`, `glab`, `tea`, and `curl` are optional absolute paths;
`env`, `hosts`, `teaLogins`, and `giteaWrite` are explicit settings.
`timeoutMs` controls each tool call. Both `allowNetwork` and `allowWrites`
default to false; without network opt-in the bridge runs no tools at all.
Paths and settings should come from operator configuration.

For the project picker, call `github_repositories(host_home, query, limit)`
only after authorizing access to the host-wide GitHub account. It needs
`allowNetwork: true` and an explicit `gh` path. An empty query lists recent
repositories. Searches rank private results first and respect explicit
visibility filters. The bridge deduplicates matches and constructs URLs
from validated GitHub names using the configured HTTPS or SSH preference.
All commands in a search share one timeout. This operation neither reads
the current checkout's remote nor starts a clone.

Have the host authenticate the caller and resolve the registered workspace
directory, then pass that path to `handle_wire(cwd, inner_message)`. The
returned JSON already includes the outer session envelope. Supported reads
include checkout status, GitHub and forge search, pull request timeline,
GitHub check runs and annotations, and GitLab pipeline details. The adapter
does not use a message-supplied path, remote, or repository override. Legacy
GitHub messages stay scoped to GitHub. Timelines include one bounded page
of provider comments/reviews; provider drill-down and inline review threads
are not included. Gitea-family check details are unavailable.

`rpc_access(action)` classifies `forge.list`, `forge.current`,
`forge.inspect`, `forge.edit`, `forge.close`, and `forge.reopen`.
Call `rpc(cwd, action, args, can_write)` with the host's authorization result
for that workspace. Mutations require both host configuration and a write
grant. List accepts optional `state` and `limit`; inspect/close/reopen use a
numeric `number`; edit takes `number` and optional `title` or `body`.

## GitHub pull request writes

An operator must configure absolute `git` and `gh` paths, set
`forge.allowNetwork` and `forge.allowWrites`, and trust the workspace ID
through `trustedWorkspaces`. The daemon authorizes the graphical operation,
`forge.inspect` and `forge.edit` against the registered checkout before
discovery and the resolved target before dispatch. A successful request
does not confer authority to replay it after revocation.

Use `prepare_create` or `prepare_merge`, then the matching `recheck_*` and
`execute_*` methods with the same checkout and bridge. Creation uses an
already-pushed branch in the same repository. Merge requires one matching
open PR and refuses a full 100-result page. Direct merge and enable-auto-merge
include the expected head SHA. Disable uses the immutable PR node ID;
GitHub has no expected-head predicate for this action. Neither creation
nor base retargeting can be guarded atomically by the provider. The host
treats an unverifiable acknowledgment as uncertain and never repeats it.
These operations do not bypass branch protection or merge queues.

## Agent watches

The daemon rereads the configured origin and checks the caller's current
permissions when polling. It admits up to 64 watches per host and runs at
most four reads at once. A snapshot has a seven-second budget. Each activity
source may return up to three pages of 100 records (50 with tea). Requests
use the registered host and numbered pages; the host never follows a link
from a response header. A read that exceeds the budget or cannot establish
check completeness does not replace a good snapshot. This includes an
ambiguous 100-item GitHub CLI check rollup. Polling is not a complete record
of events that disappeared between observations.

The host waits 30 seconds before queuing a change notice. Remote comments,
check titles and author names do not become automatic agent prompts.
Trusted local state keeps observation IDs and pending notice receipts across
restarts. Deleting the subscription does not cancel an already running turn.
