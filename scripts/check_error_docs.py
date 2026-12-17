#!/usr/bin/env python3
"""Check that the error troubleshooting table covers every SplitStreamError."""
from pathlib import Path
import re
import sys

root = Path(__file__).resolve().parent.parent
errors = (root / "contracts/vault/src/errors.rs").read_text()
docs = (root / "docs/contract-reference.md").read_text()
variants = re.findall(r"^\s*(\w+)\s*=\s*(\d+),", errors, re.M)
missing = []
for name, code in variants:
    if not re.search(rf"\|\s*{code}\s*\|\s*`{name}`\s*\|", docs):
        missing.append(f"{name}={code}")
if missing:
    print("missing error table rows: " + ", ".join(missing))
    sys.exit(1)
print(f"error table covers all {len(variants)} variants")
