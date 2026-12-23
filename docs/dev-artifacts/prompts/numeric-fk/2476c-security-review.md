# Brief 2476c: security review of the unread part of landing 2

Task #2476. Agent type: `sm`. Read only, in worktree `next-landing` at `8d39f0f48`. An earlier reviewer allowed `8149667aa` except for the two commits named below.

Read:

1. `9977e451e` (client dictionary scoping, the last differences between the clients) and `cc2889f2e` (seed export and install).
2. Everything in `git log 8149667aa..8d39f0f48`, above all: the outcome of partly applied batches (`950929194`), old journal writes kept out of a table created again (`b0d5bb27c`), unsigned integers above `i64::MAX` written as numbers (`0d7a5719d`).

Look for: a bypass of rights, data shown to the wrong user or taken from another server's dictionary, lost or duplicated writes, a wrong answer, a secret in a log or an error, input of a peer that makes the process stop or grow without bound. For the integer change: every place that compared, hashed, indexed or decoded the earlier text form, and rows stored before it. For the journal change: a bound that is too high would skip writes that must be replayed; prove or refute it.

Report in English, one message: a verdict (may land, or may not and why), then findings by severity, each with file and line, a concrete sequence that triggers it, and how sure you are. No wishes and no style. Name what you did not read.

Change no file. No compilation, build or test run: no `cargo`, no `npm`, no `tsc`, no `vitest`. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
