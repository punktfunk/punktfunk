#!/usr/bin/env python3
"""Print the newest canary version of a generic package, or nothing.

usage: newest-package.py NAME < the registry's package list (JSON)

Canary builds are `M.m.<run>`, with a `.0` after it for MSIX, and a run number of at least 1000.
Aliases such as `latest` and stable releases are skipped.
"""

import json
import re
import sys

versions = [
    tuple(map(int, p["version"].split(".")))
    for p in json.load(sys.stdin)
    if p["name"] == sys.argv[1] and re.fullmatch(r"\d+\.\d+\.\d{4,}(\.0)?", p["version"])
]
if versions:
    print(".".join(map(str, max(versions))))
