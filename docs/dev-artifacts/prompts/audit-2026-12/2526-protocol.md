# #2526 The protocol before 0.1.0: room for what comes later

Read `00-common.md` first. Report: `20261224-072727-audit-group-5-architecture.md`, items 33.4, 35.1-35.4, 36.1, 36.2, 36.5.

Order:

1. 35.3: the numbers of `wire-dictionary.json` may only be appended. A check in the existing Python gates compares it with the merge base; a removed or reused number fails and is named.
2. 35.1: an older client meets a newer server. Rust, TypeScript and Node keep an unknown error code and unknown members of an error (code as a number, "not retryable") instead of failing to decode the reply. Common vectors for the three clients with a reply "from the future".
3. 35.2: the version is judged before the strict decode, and a refusal names the range the server supports. Announcing the range and features at login only if it fits the existing handshake without breaking today's clients; otherwise describe the options in your report.
4. 35.4: remove what was frozen by accident (dead members, `lang` by default, wasm as base64 text) only where no client of this repository uses it and the change is made in all three. Mark each as "Breaking:".
5. 33.4: the stored form of the DDL status gets a type of its own, apart from the protocol type; what is on disk today stays readable.
6. 36.1: `non_exhaustive` on public enums and option structs of the Rust client, and a constructor for `ConnectOptions`. 36.2: fewer public items where nothing outside uses them. No version changes.

Not yours, the owner decides: moving a table to another engine, compiling Rust on the server, two Node packages (36.4), the status of the `shamir` language. Report what you meet there, change nothing.

Another branch adds the members 4 and 5 (`changelog_retention_*`) to `DurabilityOverride` and `RepoDurability`: do not take these numbers.
