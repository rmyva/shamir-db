#!/usr/bin/env python3
"""Cut the registry fallbacks out of the napi-generated `native/index.js`.

The project publishes no platform packages, so the loader must not require
them: anyone could own those names. Runs after every `napi build`.
"""

import re
import sys
from pathlib import Path

PREFIX = "@shamir/client-node-"

# napi names the optional platform packages after `binaryName`, and emits them
# bare (`shamir-client-win32-x64-msvc`) or scoped (`@shamir/client-node-win32-x64-msvc`)
# depending on the generator version: strip both, and never trust one shape alone.
PACKAGE_NAME = r"(?:@shamir/client-node-|@shamir/shamir-client-|shamir-client-)"
PACKAGE_TRY = re.compile(
    r"^( +)try \{\n\1  const binding = require\('" + PACKAGE_NAME + r"[^']+'\)\n"
    r".*?^\1\} catch \(e\) \{\n\1  loadErrors\.push\(e\)\n\1\}\n",
    re.MULTILINE | re.DOTALL,
)
WASI_BLOCK = re.compile(
    r"^  if \(!wasiBindingLoaded && [^\n]*\{\n(?:(?!^  \}\n).)*?^  \}\n",
    re.MULTILINE | re.DOTALL,
)
LOAD_MESSAGE = re.compile(
    r"const error = new Error\(\n\s*`Cannot find native binding\. `.*?\n    \)\n",
    re.DOTALL,
)
CLEAR_MESSAGE = """const error = new Error(
      `Cannot find native binding of @shamir/client-node for ${process.platform}-${process.arch}. ` +
        'This package carries no working file for this platform and none is published ' +
        'to the npm registry: build the binding from the sources of the project.',
    )
"""
FOREIGN = re.compile(r"""['"]""" + PACKAGE_NAME)


def strip_loader(source):
    """Return the loader without package requires; raise if napi changed shape."""
    text = PACKAGE_TRY.sub("", source)
    text = WASI_BLOCK.sub(lambda m: "" if FOREIGN.search(m[0]) else m[0], text)
    if CLEAR_MESSAGE not in text:
        text, count = LOAD_MESSAGE.subn(lambda _: CLEAR_MESSAGE, text)
        if count != 1:
            raise ValueError("load error message not found in the generated loader")
    if FOREIGN.search(text):
        raise ValueError(f"the generated loader still names a {PREFIX}* package")
    return text


def main(argv):
    path = Path(argv[1])
    source = path.read_bytes().decode("utf-8").replace("\r\n", "\n")
    path.write_bytes(strip_loader(source).encode("utf-8"))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
