# Lane briefs of the numeric field-id program (integration branch numeric-fk-int-2210)

Each file is the exact brief given to one rush lane (`w<wave>-<slug>.md`). Briefs are committed
before or together with the merge of the lane they produced (CLAUDE.md, "Delegated work —
prompt-first"); continuation prompts that only pass reviewer findings back are not kept.

## Lane rules (decided in the 2026-12-21 process review)

1. Every lane runs with harness verification (`rush run --verify`): Rust lanes run
   `cargo fmt -- --check`, `scripts/ci/check_layout.py` and `cargo clippy --all-targets -- -D warnings`
   for their crates under the machine lock `cargo` and one shared warm target directory;
   TypeScript lanes run `tsc --noEmit` and the whole vitest suite under the lock `ts`.
   Only the harness rounds and the orchestrator's own gates count as verification; claims in a
   lane report are not evidence.
2. A lane that must run clippy itself uses the same lock and CPU cap as the harness.
3. Briefs state goal, acceptance, scope, siblings and constraints; they do not prescribe step
   order or timing.
4. A lane is merged with `rush worktree merge <slug> --into <branch>` only after its harness
   rounds and the orchestrator's review of the diff; its worktree and branch are removed after
   the merge.
5. Before a full-tier CI round, the candidate head is pushed once without the `[ci full]` marker
   and the quick compile jobs (`reference-datadir`, `package check`) must pass: clippy does not
   instantiate generics, so monomorphization errors appear only in a real build.
6. The fork is used only to run CI. As soon as a full-tier run is green, the same commit goes into
   a pull request to upstream `master` and is merged; work is not accumulated in the fork. Until
   the integration branch lands, it accepts only fixes for red CI.
7. Authorization lanes merge into the candidate branch `numeric-fk-auth-2210`, which lands in
   upstream `master` as its own pull request after the integration branch.
