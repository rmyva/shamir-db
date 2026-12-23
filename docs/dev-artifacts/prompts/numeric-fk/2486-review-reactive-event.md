# Brief 2486: review of the reactive event

Task #2484 (called 2485 in the lane). Agent type: `sm`. Read only, in worktree `index-life-2482`, branch `landing-5`: the commit `fix(subscriptions): a reactive delivery sees its event again`. You had no part in this work; `2485-reactive-event.md` says what was wanted.

1. **Admission.** The raw preflight walker, the insert template and the write operand validators now admit tag 16. Is there a way for `Reactive` to reach storage, a catalogue (schema default, migration, stored subscription, replicated event) or a comparison as nothing: an entry point that skips `refuse_event`, a record that does not decode there but does later, `may_carry_operand` missing a form, a value position that `FieldUsage` or `bind_*` does not walk?
2. **Delivery.** Every value position of a delivered batch and call gets the value, nested loops and sub-batches included. Re-encoded insert records are the same record otherwise (canonical bytes, limits, depth). Validation of the subscription at subscribe time still refuses what the delivery cannot run. A commit version above `i64::MAX`.
3. **Rights.** The event tells the subscriber nothing about a change he may not see (filter, table rights, the key of a hidden or deleted row).
4. **Cost** for a delivery without event references, with a large body and many subscribers.
5. **TypeScript and Node.** `{ $event: … }` as an operand in every write and filter position; data that a user stored under such a key before; the two codecs agree with the server.
6. **Tests** that cannot fail; tests that were inverted and with them a guarantee that is gone.

Report in English, one message: a verdict (ready, or not and why), then findings by severity with file and line, the concrete request, expected and actual result, how sure you are. No wishes and no style. Name what you did not read.

Change no file. No compilation, build or test run. No git command that changes the tree, the index or a branch. No sub-agents. Never kill a process.
