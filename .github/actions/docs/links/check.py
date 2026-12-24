"""Check the links of the public documentation. Standard library only.

usage: check.py   (from the repository root)

Fails when a relative link names a missing file, when an anchor names a
missing heading of a Markdown page, or when a page mentions in backquotes a
source file that does not exist (moved files leave such mentions behind).
Links to other sites are not opened. Fails as well when an operation of the
wire dictionary is not named in the DDL reference (its last section lists all).
"""
import functools
import json
import pathlib
import re
import subprocess
import sys
import urllib.parse

PAGES = [
    "README.md", "AGENTS.md", "CONTRIBUTING.md", "SECURITY.md", "docs/README.md",
    "docs/guide-docs/*.md", "docs/dev-artifacts/packaging/*.md",
    "crates/client/shamir-client-ts/docs/*.md",
]
FENCE = re.compile(r"^ *(```|~~~).*?^ *\1[^\n]*$", re.S | re.M)
LINK = re.compile(r"\]\(<?([^)\s>]+)>?(?: \"[^\"]*\")?\)")
SOURCE = re.compile(
    r"`((?:crates|deploy|docs|scripts|tools)/[\w./-]+\.(?:rs|ts|js|py|sh|md|toml|ktav|json|yml))\b")

DICTIONARY = pathlib.Path("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json")
REFERENCE = pathlib.Path("docs/guide-docs/reference/DDL.md")


def blank(match):
    """Drop the text, keep the lines, so that reported numbers stay right."""
    return "\n" * match.group(0).count("\n")


@functools.lru_cache(maxsize=None)
def anchors(path):
    text = FENCE.sub(blank, path.read_text(encoding="utf-8"))
    found = set(re.findall(r"<a (?:id|name)=\"([^\"]+)\"", text))
    seen = {}
    for title in re.findall(r"^#{1,6} +(.+?) *#*$", text, re.M):
        title = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", title)
        slug = re.sub(r"[^\w\- ]", "", title.lower()).replace(" ", "-")
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        found.add(f"{slug}-{count}" if count else slug)
    return found


def problems(page):
    text = FENCE.sub(blank, page.read_text(encoding="utf-8"))
    for match in LINK.finditer(text):
        link = urllib.parse.unquote(match.group(1))
        if re.match(r"[a-z][a-z0-9+.-]*:", link):
            continue
        name, _, anchor = link.partition("#")
        target = page.parent / name if name else page
        line = text.count("\n", 0, match.start()) + 1
        if not target.exists():
            yield line, f"no such file: {link}"
        elif anchor and target.suffix == ".md" and anchor not in anchors(target.resolve()):
            yield line, f"no such heading: {link}"
    for match in SOURCE.finditer(text):
        if not pathlib.Path(match.group(1)).exists():
            yield text.count("\n", 0, match.start()) + 1, f"no such file: {match.group(1)}"


def unnamed_operations():
    variants = json.loads(DICTIONARY.read_text(encoding="utf-8"))["types"]["BatchOp"]["variants"]
    listed = REFERENCE.read_text(encoding="utf-8").partition("## All operations by name")[2]
    if not variants or not listed:
        return ["the list of operations"]
    return [v["wire"] for v in variants if f"`{v['wire']}`" not in listed]


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    listed = subprocess.run(
        ["git", "ls-files", "-z", *PAGES], check=True, capture_output=True, text=True,
        encoding="utf-8",
    ).stdout.split("\0")
    pages = [pathlib.Path(name) for name in listed if name]
    if not pages:
        sys.exit("documentation links: no page found")
    failed = 0
    for page in pages:
        for line, problem in problems(page):
            failed += 1
            print(f"::error file={page.as_posix()},line={line}::{problem}")
    for name in unnamed_operations():
        failed += 1
        print(f"::error file={REFERENCE.as_posix()}::operation without a mention: {name}")
    print(f"documentation links: {len(pages)} pages, {failed} problem(s)")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
