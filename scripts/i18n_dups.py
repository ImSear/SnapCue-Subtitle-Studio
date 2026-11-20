#!/usr/bin/env python3
"""Lists dictionary keys that appear in several i18n shards (and flags those with different translations).

Usage: python -X utf8 scripts/i18n_dups.py [--fix]
  --fix  removes from the later shards every duplicate whose translation is identical (keeps the first occurrence).
Conflicts (same key, different English) are only reported: pick one by hand.
"""
import re
import sys
from collections import defaultdict
from pathlib import Path

SHARDS = sorted(Path("crates/searsub/src/i18n/shards").glob("en_*.rs"))
ENTRY = re.compile(r'^\s*\(\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\)\s*,?\s*$')


def main() -> int:
    fix = "--fix" in sys.argv
    seen = defaultdict(list)
    lines = {}
    for shard in SHARDS:
        lines[shard] = shard.read_text(encoding="utf-8").split("\n")
        for number, line in enumerate(lines[shard]):
            match = ENTRY.match(line)
            if match:
                seen[match.group(1)].append((shard, number, match.group(2)))
    conflicts = 0
    removed = 0
    for key, places in seen.items():
        if len(places) < 2:
            continue
        english = {e for _, _, e in places}
        if len(english) > 1:
            conflicts += 1
            print(f"CONFLICT {key!r}:")
            for shard, number, e in places:
                print(f"    {shard.name}:{number + 1}: {e!r}")
        elif fix:
            for shard, number, _ in places[1:]:
                lines[shard][number] = None
                removed += 1
    if fix:
        for shard, content in lines.items():
            shard.write_text("\n".join(l for l in content if l is not None), encoding="utf-8")
    print(f"{sum(1 for p in seen.values() if len(p) > 1)} repeated keys, {conflicts} conflicts, {removed} duplicates removed")
    return 1 if conflicts else 0


if __name__ == "__main__":
    sys.exit(main())
