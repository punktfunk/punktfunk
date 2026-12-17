#!/usr/bin/env python3
"""Print the lead of release notes: the Markdown before the first `## ` section.

usage: release-lead.py LIMIT < docs/releases/vX.Y.Z.md

Discord's announcement and the update manifest's `notes` both carry this text. Notes that open
with a section count whole. A lead over LIMIT characters ends at a paragraph or a word.
"""

import sys


def lead_of(body, limit):
    lead = body.split("\n## ", 1)[0].strip() or body.strip()
    if len(lead) <= limit:
        return lead
    cut = lead.rfind("\n\n", 0, limit)
    if cut < limit // 2:
        cut = lead.rfind(" ", 0, limit)
    return lead[: cut if cut > 0 else limit].rstrip() + " …"


if __name__ == "__main__":
    sys.stdin.reconfigure(encoding="utf-8")
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stdout.write(lead_of(sys.stdin.read(), int(sys.argv[1])))
