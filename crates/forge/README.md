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
  The library cannot merge, push commits, delete branches or run
  arbitrary forge commands. Metadata changes go over stdin.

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
