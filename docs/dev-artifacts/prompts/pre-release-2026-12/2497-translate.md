# #2557 and #2558 English pages of the guide

Read `00-common.md` first. Two agents share this brief; your prompt names your pages.

- #2557: `docs/guide-docs/guide/00-quickstart.md`, `01-queries.md`, `02-durability.md`
- #2558: `docs/guide-docs/guide/04-access.md`, `06-search.md`

1. The English text takes the present path. The Russian original moves to `docs/guide-docs/guide/ru/<same name>`, its relative links corrected. Each page links to the other language at the top. If a page is already English in part, keep what is good.
2. Translate the meaning, plainly: short sentences, one term for one thing (use the words of `reference/OQL.md`, `reference/DDL.md` and `KNOWN_LIMITATIONS.md`). Nothing added, nothing dropped, no promise made stronger. Code blocks, JSON, commands, field names and numbers stay byte for byte; comments inside code are translated.
3. Where the text disagrees with the code or with another page, check the code, correct both languages and report it.
4. The headings change, so the anchors change: find every link to an old anchor of your pages in the repository (all documents, comments in code, `docs/dev-artifacts/packaging`), and correct it. Read `.github/actions/docs/links/check.py` for the anchor rule.
5. CI runs parts of these pages: `.github/actions/docs/quickstart/run_page.py` executes page 0, `.github/actions/docs/examples` checks the types. Read both and see whether they look for Russian headings or a list of files; correct them, and keep the Russian copies out of double runs unless that costs nothing.
6. Use the name `ShamirDB`. No numbers of internal tasks in the text.

Your files: your pages, their `ru/` copies, links to them, the three scripts named above only where a heading or path forces it (report it: the other agent may touch the same line).
