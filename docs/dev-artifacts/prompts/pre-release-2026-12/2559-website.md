# #2559 The site, built but not published

Read `00-common.md` first, then `docs/dev-artifacts/packaging/02-website.md`. The owner accepted its recommendations on 25.12.

1. `website/`: Starlight (Astro) with its own `package.json` and exact versions, each at least 3 days old. English is the root language, Russian the second (`/ru/`). Search is the built-in one. No analytics, no fonts or scripts from other hosts.
2. The documentation is not copied into git: a small script maps `docs/guide-docs/` into the site at build time, with titles, links and anchors rewritten; a link that leads nowhere fails the build. Internal documents (`docs/dev-artifacts`) are not part of the site. Pages `guide/00, 01, 02, 04, 06` are being translated: English at the same path, Russian in `docs/guide-docs/guide/ru/`. The other pages may still be Russian: show them with Starlight's notice of a missing translation, do not translate them.
3. The map of §2 with what exists today; sections without a source are left out, not filled with placeholders. The front page by §3 with the texts of `01-positioning.md`; no recording yet, no logos, no comparison with other products (its cells are unverified). `/when-to-use` from `01-positioning.md` §3.
4. `.github/workflows/website.yml`: on pull requests that touch `website/` or `docs/guide-docs/`, plus manual. `npm ci`, build, internal link check, the result as an artifact. **No deployment, no Pages permission.** Actions pinned by SHA as in the other workflows. Not a required check.
5. The npm tree of the site must not reach the product: see how `scripts/ci/matrix`, the layout check and the supply-chain workflow treat a new top-level folder, and set the narrowest rule.

The lock file: `npm install --package-lock-only --ignore-scripts` inside `website/` is allowed, nothing else of npm.

Your files: `website/`, the new workflow, the rules of point 5. Not yours: `README.md`, `docs/guide-docs`.
