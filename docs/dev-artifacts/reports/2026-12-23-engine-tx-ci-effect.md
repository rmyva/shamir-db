# What the crate shamir-engine-tx changed in CI (task #1924)

Compared: the last full upstream run before the cut (pull request 716, run
50987664335) and the first one after it (pull request 718, run 51246298075).
One run each, and 718 also brought other work, so differences of a few minutes
mean nothing.

| Job | 716, min | 718, min |
|---|---|---|
| test build archive, Ubuntu / Windows | 11 / 16 | 11 / 15 |
| clippy, Ubuntu / Windows | 3 / 5 | 3 / 6 |
| lib tests, Ubuntu | 11 | 14 |
| lib tests, Windows | 32 | 27 and 21 (two machines) |
| integration tests, Ubuntu / Windows | 12 / 50 | 17 / 48 |
| live Node binding | not in the run | 37 |

Size after the cut: shamir-engine 107 535 lines in 451 files, shamir-engine-tx
63 365 lines in 296 files (sources with their tests).

Selected packages for a one-file change (`test_matrix.py --changed`):

- in shamir-engine-tx: tx, engine, db, sync, server, server-security, e2e;
- in shamir-engine: the same without tx, whose own lib run is 55 tests, 6 s.

## Conclusion

The cut gives no measurable CI gain. Compilation takes the same time, and a
change on either side still selects every crate above. The benefit is the
boundary between the layers.

The time is elsewhere. The longest jobs are the Windows integration tests
(48 min) and the live Node lane (37 min); in the Ubuntu lib run the most test
time belongs to shamir-server (921 s), shamir-sync (418 s) and
shamir-server-security (398 s). Further cuts of the engine will not shorten a
run; splitting the Windows integration job over two machines, as was done for
the lib tests, will.
