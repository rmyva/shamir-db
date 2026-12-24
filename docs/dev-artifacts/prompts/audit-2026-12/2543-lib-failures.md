# #2543 to #2546 Failures of the first full unit test run of the combined landing

Read `00-common.md` first. The combined branch holds all repairs of #2513 to #2542. Its first full run of the unit tests on Linux passed 15 043 of 15 062. Your prompt names your failures and the log.

For each one:

1. Read the test, the message in the log and the code it exercises. Find the change that made it fail: `git log origin/master..HEAD -- <file>` and `git show`. State the mechanism before you edit.
2. Decide which side is wrong. A test may be changed only when the behaviour was changed on purpose: name the commit or the `CHANGELOG.md` entry that says so, and keep what the test protects (a cancelled leader, atomicity, no lost event). If you cannot name such a decision, the product is wrong and is repaired there. Never loosen an assertion, raise a time limit, or ignore a test to make it pass.
3. A new test of this campaign that fails has never passed: it may be wrong itself or may have found a real defect. Say which, with the reason.
4. Look for other tests and code with the same assumption, and repair them in the same change: every further run costs more than an hour.
5. A test that hangs or fails only sometimes gets its mechanism named, not a retry.

You may not run tests. Trace the values by reading, step by step, until the asserted result follows from the code, and write that trace shortly into your report for each failure.
