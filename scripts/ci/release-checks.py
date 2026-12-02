#!/usr/bin/env python3
"""Print every check that reported on one commit, as JSON: a release's stored test record.

A run's log expires with the runner's retention. A release asset stays as long as the release,
so `announce` attaches this file to it. Each entry names a workflow job, its result and its run.

    release-checks.py <tag> <commit> > punktfunk-<version>-checks.json

Reads GITHUB_SERVER_URL and GITHUB_REPOSITORY, and GITEA_TOKEN when it is set. A check that did
not succeed is named on stderr and stays in the record: `announce` is the human gate, not this.
"""

import json
import os
import sys
import urllib.request

FIELDS = ("context", "status", "description", "target_url", "updated_at")


def main() -> int:
    tag, commit = sys.argv[1], sys.argv[2]
    url = (
        f"{os.environ['GITHUB_SERVER_URL']}/api/v1/repos/{os.environ['GITHUB_REPOSITORY']}"
        f"/commits/{commit}/status?limit=50&page="
    )
    token = os.environ.get("GITEA_TOKEN")
    checks = []
    # 40 pages is 2000 checks, twenty times a release's count. The bound ends a server that
    # ignores `page` and repeats itself.
    for page in range(1, 41):
        req = urllib.request.Request(f"{url}{page}")
        if token:
            req.add_header("Authorization", f"token {token}")
        with urllib.request.urlopen(req, timeout=30) as resp:
            got = json.load(resp).get("statuses") or []
        if not got:
            break
        checks += [{k: s.get(k) for k in FIELDS} for s in got]
    if not checks:
        print(f"no check reported on {commit}", file=sys.stderr)
        return 1
    checks.sort(key=lambda c: str(c["context"]))
    for c in checks:
        if c["status"] not in ("success", "skipped"):
            print(f"{c['status']}: {c['context']}", file=sys.stderr)
    json.dump({"tag": tag, "commit": commit, "checks": checks}, sys.stdout, indent=1)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
