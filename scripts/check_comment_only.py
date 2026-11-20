#!/usr/bin/env python3
"""Checks that a change only touched comments (Rust and C sources), and lists comments that are still in Spanish.

Usage:
  python scripts/check_comment_only.py verify [BASE]    # BASE defaults to HEAD: compares the working tree with it
  python scripts/check_comment_only.py spanish [PATH...] # lists comments that still look Spanish (default: crates/)

`verify` strips every comment from both versions of each changed .rs/.c/.h file, collapses whitespace and compares the
result. Any difference (a code token, a string literal, an attribute) is reported and the exit code is 1.
"""
import re
import subprocess
import sys
from pathlib import Path

SPANISH_CHARS = re.compile(r"[áéíóúñÁÉÍÓÚÑ¿¡]")
SPANISH_WORDS = re.compile(
    r"\b(el|la|los|las|un|una|de|del|que|con|para|por|como|cuando|si|no|se|es|en|al|su|sus|hay|solo|sin|más|esta|este|"
    r"estos|estas|ya|todo|todos|línea|líneas|vídeo|fotograma|archivo|ventana|panel|usuario|tiempo|texto|valor|"
    r"devuelve|abre|crea|guarda|pide|según|aunque|porque|también|donde|cada|entre|desde|hasta)\b",
    re.IGNORECASE,
)


def strip_comments(src: str) -> str:
    """Removes comments, keeping string and char literals. Handles nested /* */ (Rust) and raw strings."""
    out = []
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            while i < n and src[i] != "\n":
                i += 1
            out.append(" ")
        elif c == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < n and depth:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            out.append(" ")
        elif c == "r" and re.match(r'r#*"', src[i:i + 8]) and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            m = re.match(r'r(#*)"', src[i:])
            hashes = m.group(1)
            end = src.find('"' + hashes, i + len(m.group(0)))
            end = n if end < 0 else end + 1 + len(hashes)
            out.append(src[i:end])
            i = end
        elif c == '"':
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                    continue
                if src[j] == '"':
                    j += 1
                    break
                j += 1
            out.append(src[i:j])
            i = j
        elif c == "'":
            m = re.match(r"'(\\.[^']*|[^\\'])'", src[i:i + 12])
            if m:
                out.append(m.group(0))
                i += len(m.group(0))
            else:
                out.append(c)  # lifetime
                i += 1
        else:
            out.append(c)
            i += 1
    return re.sub(r"\s+", " ", "".join(out)).strip()


def comments_of(src: str):
    """Yields (line, text) of every comment."""
    for m in re.finditer(r"//[^\n]*|/\*.*?\*/", src, re.DOTALL):
        line = src.count("\n", 0, m.start()) + 1
        yield line, m.group(0)


def looks_spanish(text: str) -> bool:
    body = re.sub(r"^(//[/!]?|/\*+|\*+/?)\s*", "", text.strip())
    if SPANISH_CHARS.search(body):
        return True
    return len(SPANISH_WORDS.findall(body)) >= 3


def changed_files(base: str):
    names = subprocess.run(["git", "diff", "--name-only", base], capture_output=True, text=True, check=True).stdout.split()
    return [n for n in names if n.endswith((".rs", ".c", ".h")) and Path(n).exists()]


def verify(base: str) -> int:
    bad = 0
    for name in changed_files(base):
        old = subprocess.run(["git", "show", f"{base}:{name}"], capture_output=True, text=True, encoding="utf-8")
        if old.returncode != 0:
            continue  # new file: nothing to compare
        new = Path(name).read_text(encoding="utf-8")
        if strip_comments(old.stdout) != strip_comments(new):
            print(f"CODE CHANGED (not only comments): {name}")
            bad += 1
    print("comments only: ok" if not bad else f"{bad} file(s) with changes that are not comments")
    return 1 if bad else 0


def spanish(paths) -> int:
    total = 0
    for root in paths or ["crates"]:
        for path in sorted(Path(root).rglob("*")):
            if path.suffix not in (".rs", ".c", ".h") or "target" in path.parts:
                continue
            src = path.read_text(encoding="utf-8", errors="replace")
            for line, text in comments_of(src):
                if looks_spanish(text):
                    total += 1
                    print(f"{path}:{line}: {text.strip()[:110]}")
    print(f"{total} comment(s) that look Spanish")
    return 0


if __name__ == "__main__":
    command = sys.argv[1] if len(sys.argv) > 1 else "verify"
    if command == "verify":
        sys.exit(verify(sys.argv[2] if len(sys.argv) > 2 else "HEAD"))
    if command == "spanish":
        sys.exit(spanish(sys.argv[2:]))
    print(__doc__)
    sys.exit(2)
