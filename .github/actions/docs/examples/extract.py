"""Collect the code blocks of Markdown files into one file for a type check.

usage: extract.py OUT FILE.md...

The extension of OUT picks the blocks: .ts takes ```ts, .mjs takes ```js,
.rs takes ```rust. Each block becomes a function with `client` in scope (and,
for .ts, `db`), as the pages say. A value a page leaves to the reader is
declared for all its blocks by a comment:
<!-- ts-declare name: Type -->   (js-declare, rust-declare alike)
Imports are shared by the blocks of a run.
A page without a block fails: its examples would silently stop being checked.
"""
import pathlib
import re
import sys

LANGUAGES = {".ts": "ts", ".mjs": "js", ".rs": "rust"}
IMPORT = re.compile(r"import (?:type )?\{([^}]*)\} from '@shamir/client';\n?")
REQUIRE = re.compile(
    r"^ *const \{([^}]*)\} = require\('(@shamir/client-node|@shamir/client)'\);\n?", re.M
)
OLD_REQUIRE = re.compile(r"require\('shamir-client'\)")
USE = re.compile(r"^ *use (.*?);", re.S | re.M)


def names_of(listed):
    return {name.strip() for name in listed.split(",") if name.strip()}


def blocks(language, pages):
    """(page name, line of the first code line, code, declarations) per block."""
    block = re.compile(rf"^ *```{language}\n(.*?)^ *```", re.S | re.M)
    declare = re.compile(rf"<!-- {language}-declare (.+?) -->")
    for page in map(pathlib.Path, pages):
        text = page.read_text(encoding="utf-8")
        found = list(block.finditer(text))
        if not found:
            sys.exit(f"::error::{page}: no {language} example")
        declared = declare.findall(text)
        for match in found:
            line = text.count("\n", 0, match.start()) + 2
            yield page.name, line, match.group(1), declared


def typescript(found):
    names = {"ShamirClient"}
    parts = []
    for page, line, source, declared in found:
        for listed in IMPORT.findall(source):
            names |= names_of(listed)
        code = IMPORT.sub("", source)
        if code.strip():
            extra = "".join(f", {item}" for item in declared)
            parts.append(
                f"// {page}:{line}\n"
                f"export async function example{len(parts)}"
                f"(client: ShamirClient, db: DbHandle{extra}) "
                # The inner block lets an example declare `client` or `db`.
                f"{{\n{{\n{code}}}\n}}\n"
            )
    header = (
        f"import {{ {', '.join(sorted(names))} }} from './index.js';\n"
        "type DbHandle = ReturnType<ShamirClient['db']>;\n"
    )
    return header + "\n".join(parts), len(parts)


def javascript(found):
    imports = {"@shamir/client-node": {"ShamirClient"}}
    parts = []
    for page, line, source, declared in found:
        for listed, package in REQUIRE.findall(source):
            imports.setdefault(package, set()).update(names_of(listed))
        code = REQUIRE.sub("", source)
        if OLD_REQUIRE.search(code):
            sys.exit(f"::error::{page}:{line}: the binding is '@shamir/client-node'")
        if not code.strip():
            continue
        params = [("client", "ShamirClient")]
        params += [tuple(part.strip() for part in item.split(":", 1)) for item in declared]
        doc = "".join(f" * @param {{{kind}}} {name}\n" for name, kind in params)
        parts.append(
            f"// {page}:{line}\n/**\n{doc} */\n"
            f"export async function example{len(parts)}"
            f"({', '.join(name for name, _ in params)}) "
            f"{{\n{{\n{code}}}\n}}\n"
        )
    seen = [name for listed in imports.values() for name in listed]
    if len(seen) != len(set(seen)):
        sys.exit("::error::one name is required from two packages")
    header = "".join(
        f"import {{ {', '.join(sorted(listed))} }} from '{package}';\n"
        for package, listed in sorted(imports.items())
    )
    return header + "\n" + "\n".join(parts), len(parts)


def use_paths(source):
    """(imported name, full path) of every flat `use` of a block."""
    for declaration in USE.findall(source):
        prefix, brace, listed = declaration.partition("{")
        if "{" in listed:
            sys.exit(f"::error::nested `use` braces are not supported: {declaration}")
        if brace:
            paths = [prefix + item for item in names_of(listed.rstrip().rstrip("}"))]
        else:
            paths = [declaration]
        for path in paths:
            path = " ".join(path.split())
            yield path.split(" as ")[-1].split("::")[-1], path


def rust(found):
    imports = {"Client": "shamir_client::Client"}
    parts = []
    for page, line, code, declared in found:
        for name, path in use_paths(code):
            if imports.setdefault(name, path) != path:
                sys.exit(f"::error::{page}:{line}: `{name}` is imported from two paths")
        params = ", ".join(["client: Client", *declared])
        parts.append(
            f"// {page}:{line}\n"
            f"mod example{len(parts)} {{\n"
            "use super::imports::*;\n"
            f"pub async fn run({params}) -> Result<(), Box<dyn std::error::Error>> {{\n"
            f"{{\n{code}}}\n"
            "Ok(())\n}\n}\n"
        )
    header = "#![allow(unused, clippy::all)]\nmod imports {\n"
    header += "".join(f"pub use {path};\n" for _, path in sorted(imports.items()))
    return header + "}\n\n" + "\n".join(parts) + "\nfn main() {}\n", len(parts)


def main():
    out = pathlib.Path(sys.argv[1])
    language = LANGUAGES.get(out.suffix)
    if language is None:
        sys.exit(f"::error::{out}: the output is one of {', '.join(LANGUAGES)}")
    render = {"ts": typescript, "js": javascript, "rust": rust}[language]
    text, count = render(blocks(language, sys.argv[2:]))
    out.write_text(text, encoding="utf-8", newline="\n")
    print(f"{count} examples")


if __name__ == "__main__":
    main()
