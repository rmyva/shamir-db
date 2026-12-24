# #2529 Documents say what the code does; dead code goes

Read `00-common.md` first. Reports: `20261224-072615-group-8-operations-and-product.md` (D-1, D-2, D-4 to D-7; written "Д" there), `20261224-072727-audit-group-5-architecture.md` (33.1–33.8, 34, 37.3–37.6, 38), `20261224-071953-audit-group6-code-quality.md` (Б7, В3–В6, Г, Е). Several items were repaired by #2515 to #2528 in this branch: check each one first.

Order (one step after the other; stop and report rather than leave one half done):

1. Д-1: the instructions for a break-in name commands that do not exist, and there is no command to change the server key. Write what an operator can do today, step by step, each command checked in the code. No new command.
2. Д-2, Д-4 to Д-7: the threat model, floor 8 and the others promise only what the code does. Where a protection is missing, say so in one neutral sentence without a recipe.
3. The twelve comments that contradict the code (071953 Е).
4. Remove what has no user: `SessionPermissions`, `captrack`, unused dependencies, the branch `legacy_apply_then_bump`, the module `shamir_db::api`, dead `unsafe`. For each one show the search that proves it: all crates, tests, benches, examples, `cfg` features, the TypeScript and Node packages, scripts, documents. If something is used, keep it and say where. Removing a dependency changes `Cargo.lock` only by that removal; no version moves.
5. В3: the copies of the Windows access check become one; an access entry of an unknown type is a refusal.
6. One table of the error codes, checked against the code by the existing guard if there is one.
7. Not now: regrouping crates, splitting long functions, the layout rule.

No new behaviour except step 5. Other agents work at the same time on reads (`shamir-engine-table/src/read`), on the commit path (`shamir-engine-tx`, `shamir-tx`) and on loading and the clients: in those folders only comments and removals, and as few lines as possible. `KNOWN_LIMITATIONS.md` §11 and `CAPACITY_PLANNING.md` belong to #2533.
