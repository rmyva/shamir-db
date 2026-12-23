# Brief: LIVE-GATE (task #2434, part 3) - live clients become part of the required gate

`.github/workflows/ts-e2e-nightly.yml` runs the TypeScript and Node clients against a real server. It was red for eight nights and nobody noticed, because the pull request gate runs the TypeScript suite without a server binary, so every live test is skipped there. Changes that broke the live clients were merged.

## Goal

1. A pull request (full tier) and a `master` push that touch a client, the wire, the query types or builders, the engine, the server, the authorization or the transports cannot be merged when the live clients fail. Use the existing selection (`scripts/ci/matrix`, `edges.toml`, the `needs`/outputs style of `ci.yml`) and the existing merge gate (`scripts/ci/gates/merge_gate_check.py` with its inventory tests). A change that touches none of these does not pay for it. Fast-tier drafts do not run it.
2. No second copy of the test steps: the nightly, the release and the gate share one definition (a reusable workflow or a composite action, whichever fits the repository's style), and the live-evidence checks stay fail-closed: a lane that skips its tests is a failure.
3. Cost: the server binary is built once per operating system and shared by the lanes. Ubuntu is enough for TypeScript; the Node binding exists only for Windows. Measure from existing run logs what each step costs (`gh run view`), say what the gate will add to a pull request, and choose the cheapest build profile that still tests the real binary; explain the choice. The Node lane took over an hour: find out where the time goes.
4. The order of landing: the gate must not be switched on while `master` is red. Keep the change in one commit that can land right after the live lanes are green.
5. `CLAUDE.md` (CI sections) describes the new gate.

Unit tests of the CI helpers are updated and extended next to the existing ones. Third-party actions only at commit pins already used in this repository. No version, dependency or lockfile change. No secret, no publishing.

## Policy

Nothing is built or tested on this machine: no cargo, npm, tsc, vitest, no python unit tests, no workflow dispatch. Allowed: reading, `gh run list/view` for existing runs, `python -I scripts/ci/check_layout.py`. ⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. No push, no pull request, no sub-agents. At most 7 entries per folder and 1000 lines per source file. No private machine path in any file.

## Report

One standalone message in English: files changed and why; which paths select the lanes, with three examples that do and three that do not; the measured cost; how a skipped or missing lane fails the gate; what cannot be proved by reading; what is open.
