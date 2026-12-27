#!/usr/bin/python3
"""Offline read-only GitHub fixture for the pasted PR browser journey."""
import json
import sys
from urllib.parse import parse_qs

ARGS = sys.argv[1:]
ROOT = "paseo-e2e/local-fixture"
URL = f"https://github.com/{ROOT}/pull/1"
PR = {"number": 1, "title": "Use pasted PR as start ref", "html_url": URL,
      "state": "open", "labels": [], "pull_request": {},
      "base": {"ref": "main"}, "head": {"ref": "pr-branch-1"}}

if ARGS == ["auth", "status", "--hostname", "github.com"]:
    sys.exit(0)
if len(ARGS) != 6 or ARGS[:5] != ["api", "--hostname", "github.com", "--method", "GET"]:
    sys.exit(1)
resource = ARGS[5]
if resource in (f"repos/{ROOT}/issues/1", f"repos/{ROOT}/pulls/1"):
    print(json.dumps(PR))
elif resource.startswith("search/issues?"):
    query = parse_qs(resource.partition("?")[2]).get("q", [""])[0]
    assert query.startswith(f"repo:{ROOT} ") or query == f"repo:{ROOT}"
    # A text search for the digits alone does not resolve a numbered link.
    print('{"items":[]}')
elif resource.startswith(f"repos/{ROOT}/pulls?"):
    print("[]")
else:
    sys.exit(1)
