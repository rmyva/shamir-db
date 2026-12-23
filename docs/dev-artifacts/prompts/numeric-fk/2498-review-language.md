# Brief 2498: independent review of the language repairs of landing 6

Task #2488. Agent type: `sm`. Read only, in worktree `macos-2478`, branch `landing-6`.

Subject: the commit "fix(lang): five defects of the shamir language" (`git log --oneline -5`, `git show`). Author's brief: `2491-language.md`. You did not write it; assume nothing in it is right. The author never compiled it, so read for compile errors and for invalid WASM too.

Questions:

1. `back/emit/support/db/dict.rs`: walk the emitted instructions as a stack machine. Is the stack balanced on every path, are branch depths right, are the local indexes free and of the right type in each of the three helpers (parameters count as locals), is a value a reused local held still needed later? Can the length truncate, loop without end, or read past what the host wrote? What does the host do when the buffer is too small: write nothing, or a part?
2. Is the watermark right after a dump, a touch and a refresh, in every order, also when the merge reallocates its table?
3. `back/lower/expressions/expr.rs`: does every IR value stay in the block that uses it (spill and reload), for both operand orders, nullable on either side, nested `?:`/`&&`/`||`, a `-> null` call as an operand, argument, list item, record field, returned value and statement? Is a `-> null` call as a statement still valid?
4. Literals: every place where `-` stands before an integer literal, both suffixes, parentheses, a constant that does not fit.
5. The checker change for a record literal in an optional context: nested records, lists of optional records, defaults of parameters, procedures' reads. Is any program that compiled before now refused, or does one compile to a wrong value?
6. Do stored functions compiled before this change keep the old embedded code after a server restart? What does the server do with them, and does a document have to say so?
7. Tests: does each fail without the change? Does the interpreter model the language, or repeat the compiler's mistake? Can the larger generated programs exceed a limit or time budget?

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: every `cargo` command, `./scripts/test.sh`, `npm`, `tsc`, `vitest`, WASM builds, e2e and integration harnesses. If you believe a run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Read-only git is allowed. Edit no file. Do not start sub-agents. Never kill a process you did not start.

Report: one standalone message in English. Verdict first. Then findings by severity, each with file and line, the sequence that shows it, expected and actual, and how sure you are. Then what you checked without a finding, and what you did not read.
