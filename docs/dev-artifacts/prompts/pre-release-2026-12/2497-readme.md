# #2497 README and the texts people see first

Read `00-common.md` first, then `docs/dev-artifacts/packaging/README.md` and `01-positioning.md`. The owner accepted all recommendations on 25.12: the name is `ShamirDB` everywhere, the acronym is explained once; English first, Russian second; the site on Starlight in `website/`, later on GitHub Pages; opening together with the first release.

1. Rewrite `README.md` by §1 to §5 of `01-positioning.md`: what it is, for whom and for whom not, four advantages each with its limit, a query, the quick start, what it does not do, how it is tested. Every claim is checked against the code or a guide page of today; what §5 forbids does not appear. No unverified number; a number has its date and conditions. About 150 lines. Workspace layout and test commands move to `CONTRIBUTING.md` if they are missing there.
2. TypeScript blocks of `README.md` are type-checked in CI (`.github/actions/docs/examples`): keep them complete.
3. Name: replace the other spellings and `SDBQL` in user-facing documents and package descriptions (`package.json` and `Cargo.toml` `description`, texts from §7). Not in: code identifiers, historical files under `docs/dev-artifacts`, the religious dedication lines and `CLAUDE.md`. No version change, no package renamed, nothing published.
4. `docs/README.md`: the index matches what exists.

Your files: `README.md`, `CONTRIBUTING.md`, `docs/README.md`, package descriptions. Not yours: `docs/guide-docs/guide/00` to `06` (being translated), `website/`.
