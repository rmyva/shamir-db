# #2528 Tests that do not run and checks that pass by

Read `00-common.md` first. Report: `20261224-073204-audit-group7-tests-and-ci.md`, items 44.4, 44.6, 44.8, 45, 46.3–46.5, 47.1–47.4, 47.6–47.9. Done elsewhere: 44.1, 44.2, 44.3, 44.5; 44.7 belongs to #2525; 46.1 and 46.2 to #2521.

Order:

1. A guard "every test runs somewhere in CI": it compares the tests of the repository with what the jobs select, and closes the whole class of 44.1–44.4.
2. 47.1: a pull request that changes only tests of `shamir-engine-tx` does not run them. 47.2, 47.3: guards of the whole repository and undeclared reads of the guide.
3. 46.3–46.5: causes of a close before the greeting, the 2 s limits of the hostile suites, the group of fsync-heavy tests.
4. Loom: run the model of `ReaderDrainGate`; add models for the response budget, the watermark and the row locks (`RowCommitLocks`).
5. Random input with a changing seed that is printed on failure; `fuzz` under `tools/fuzz` without a new dependency of the product crates.
6. 47.6: scheduled runs are red and nobody sees it. Schedules run in the fork only. Propose, do not publish: nothing may write to GitHub from your side.
7. 44.6, 47.4 and the rest as far as they are small; list what is left with an estimate of its size.

The Python CI helpers may be tested locally: `python -I -m unittest discover -s scripts/ci/tests`. Every new job or step names its cost in minutes in your report, because machine time is short: prefer an existing job.
