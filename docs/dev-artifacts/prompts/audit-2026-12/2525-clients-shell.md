# #2525 Clients and shell: login errors, codes, examples

Read `00-common.md` first. Reports: `20261224-071953-audit-group6-code-quality.md` (Б4, Б5, Б8), `20261224-072615-group-8-operations-and-product.md` (К-1…5), `20261224-073204-audit-group7-tests-and-ci.md` (44.7).

1. Б4 (P1): `connect_host` tries a wrong password at the second address and hides the first error, `ServerIdentityChanged` included. Go on to the next address only after an error that came before any answer of the server; otherwise return that error.
2. Б5 (P1): the shell knows 33 of 112 codes, the others are "failed"; `LoginRefused` and `session_expired` look like a wrong password. Print the code and whether a repeat makes sense, in text and in JSON; derive it from the one table of codes, with a test that fails when a new code is missing.
3. К-1 and 44.7: the examples of the guide floors and of `examples/` are checked by nobody and one does not compile. Repair it and add them to the existing check of examples in CI.
4. К-3, К-4 and К-2 change public behaviour: do not change them. Write in your report what a user meets today, the options and your recommendation.
5. К-5 and Б8 as far as they are small.
