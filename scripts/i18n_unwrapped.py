#!/usr/bin/env python3
"""Lists string literals that look Spanish and are not wrapped by the i18n macros (`t!`, `tf!`, `tr(`).

Usage: python -X utf8 scripts/i18n_unwrapped.py [--files] [PATH...]   (default: crates/)
  --files  prints only the count per file.

Heuristic: a literal counts as Spanish when it has an accented letter, `¿`/`¡`, or one of a few very common Spanish
words. Literals inside `#[cfg(test)]` modules, `assert!`-style macros, doc comments, `include_str!`, `Lua` preludes and
the i18n shards themselves are skipped. It is a work list, not a verdict: identifiers and file formats can match.
"""
import re
import sys
from pathlib import Path

LITERAL = re.compile(r'(?<![\w\'])"((?:[^"\\\n]|\\.)*)"')
SPANISH = re.compile(
    r"[áéíóúñÁÉÍÓÚÑ¿¡]|\b(?:el|la|los|las|del|de|para|con|sin|por|una|un|que|no|se|su|al|más|esta|este|archivo|línea|"
    r"documento|vídeo|video|error|abrir|guardar|cerrar|descargar|cancelar|modelo|voz|texto|estilo|tiempo)\b"
)
SKIP_CALLS = ("t!(", "tf!(", "tr(", "assert", "panic!(", "expect(", "unreachable!(", "include_str!(", "debug_assert", "env!(", "concat!(", "#[ignore")
SKIP_DIRS = ("i18n/shards", "tests")


def test_module_start(lines):
    for i, line in enumerate(lines):
        if line.strip().startswith("#[cfg(test)]"):
            return i
    return len(lines)


def scan(path: Path):
    lines = path.read_text(encoding="utf-8", errors="replace").split("\n")
    end = test_module_start(lines)
    hits = []
    for number, line in enumerate(lines[:end], 1):
        stripped = line.strip()
        if stripped.startswith("//") or stripped.startswith("#["):
            continue
        for match in LITERAL.finditer(line):
            text = match.group(1)
            if len(text) < 4 or not SPANISH.search(text):
                continue
            before = line[: match.start()]
            if any(call in before[-40:] for call in SKIP_CALLS):
                continue
            # A literal alone on its line inside a multi-line macro call: look at the line above.
            if not before.strip() and number >= 2 and lines[number - 2].rstrip().endswith(("t!(", "tf!(", "tr(", "format(")):
                continue
            if re.fullmatch(r"[\w./\\:-]+", text):
                continue
            hits.append((number, text))
    return hits


def main() -> int:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    only_files = "--files" in sys.argv
    roots = [Path(a) for a in args] or [Path("crates")]
    total = 0
    for root in roots:
        files = [root] if root.is_file() else sorted(root.rglob("*.rs"))
        for path in files:
            normalized = path.as_posix()
            if any(f"/{d}/" in normalized or normalized.endswith(f"/{d}") for d in SKIP_DIRS):
                continue
            hits = scan(path)
            if not hits:
                continue
            total += len(hits)
            if only_files:
                print(f"{len(hits):4d}  {normalized}")
            else:
                for number, text in hits:
                    print(f"{normalized}:{number}: {text}")
    print(f"{total} literal(s) that look Spanish and are not wrapped", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
