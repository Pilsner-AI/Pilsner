#!/usr/bin/python3
"""Read-only synthetic GitHub CLI used inside the offline browser host."""

import json
import pathlib
import subprocess
import sys
from urllib.parse import parse_qs

REPO = "paseo-e2e-fixture/pr-pane"
ARGS = sys.argv[1:]
if ARGS == ["auth", "status", "--hostname", "github.com"]:
    sys.exit(0)

git_dir = subprocess.check_output(
    ["/usr/bin/git", "rev-parse", "--path-format=absolute", "--git-common-dir"], text=True
).strip()
data = json.loads((pathlib.Path(git_dir) / "forge-fixture.json").read_text())
number, branch, sha = (data[k] for k in ("number", "branch", "sha"))
url = f"https://github.com/{REPO}/pull/{number}"
native_state = "open" if data["state"] == "draft" else data["state"]
if ARGS[:5] == ["api", "--hostname", "github.com", "--method", "GET"]:
    endpoint = ARGS[-1]
    if endpoint.startswith(f"repos/{REPO}/pulls?"):
        requested = parse_qs(endpoint.partition("?")[2]).get("state", ["open"])[0]
        if requested not in ("all", "open" if native_state == "open" else "closed"):
            print("[]")
            sys.exit(0)
        result = [{
            "number": number, "title": data["title"], "state": native_state,
            "html_url": url, "base": {"ref": "main"},
            "head": {"ref": branch, "sha": sha}, "draft": data["state"] == "draft",
        }]
    elif endpoint.startswith(f"repos/{REPO}/issues/{number}/comments?"):
        result = [
            {
                "id": index, "body": f"Test comment {index}", "user": {"login": "fixture"},
                "created_at": f"2026-01-01T00:00:{index:02}Z", "html_url": f"{url}#issuecomment-{index}",
            }
            for index in range(1, data.get("commentCount", 0) + 1)
        ]
    elif endpoint.startswith(f"repos/{REPO}/pulls/{number}/reviews?"):
        result = []
    else:
        sys.exit("Unsupported fixture API read")
elif ARGS[:6] == ["pr", "view", str(number), "--repo", f"github.com/{REPO}", "--json"]:
    result = {
        "number": number, "title": data["title"], "state": native_state.upper(),
        "url": url, "baseRefName": "main", "headRefName": branch, "headRefOid": sha,
        "isDraft": data["state"] == "draft", "statusCheckRollup": data.get("checks", []),
    }
else:
    sys.exit("Unsupported fixture command")
print(json.dumps(result))
