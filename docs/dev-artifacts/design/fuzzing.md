# Coverage-guided fuzzing of outside input

## What runs

* Each property is one `check(&[u8])` in `crates/devtools/shamir-fuzz-checks`.
* Every pull request that touches a parser under it replays the seeds of
  `tools/fuzz/seeds/<target>/` through `check` (ordinary nextest tests).
* `.github/workflows/fuzz-nightly.yml` runs libFuzzer over each target for ten
  minutes (`gh workflow run fuzz-nightly.yml --ref <branch> -f target=<name> -f minutes=<n>`).
  The corpus lives in the Actions cache. It is not a required check.
* `tools/fuzz` is its own workspace: own `Cargo.lock`, pinned nightly in
  `tools/fuzz/rust-toolchain.toml`, Linux only.

| Target | Property |
|---|---|
| `request` | `decode_db_request` does not panic, round-trips, and accepts the canonical form of whatever the full decoder reads |
| `response` | no panic and a stable round trip of `decode_db_response` |
| `push`, `grant`, `subscription_data` | the decoder does not panic and round-trips |
| `tcp_frame`, `http_head` | the result does not depend on how the stream is cut (first nine input bytes: the cut) |
| `named_request` | no panic, a refusal has a place, depth is bounded, an accepted text lowers to bytes the server's decoder takes (with an id for every name, and with a fixed dictionary) |
| `named_reply` | no panic; an accepted reply renders again to an equal one; "not applied" only where the text says so |
| `jack_request` | one listener connection over a pipe (first byte, modulo 3: all bytes, a signed body, what follows an unproven `Jack-Auth`): it ends, is reported once, only a signed request is dispatched |
| `record_view` | `RecordView` gives the values of the full decoder |
| `admit_module`, `compile` | no panic; a compiled module is admitted |
| `numbers` | evaluator, bytes pre-filter, `IN`, MIN/MAX, ORDER BY and the index key agree; the order is transitive |

## What the checks leave out

* `numbers` never compares a float with a decimal. Filters compare that pair
  through `f64`, ORDER BY compares it exactly, and the index key separates a
  non-integral float from the equal-looking decimal.
* `record_view` skips records nested 128 levels or deeper (the view refuses
  them, the full decoder does not), and compares non-canonical input only when
  the view can walk all of it.

* `named_reply` accepts a re-rendered reply that a size bound refuses: tags and
  `$map` add levels and values.
* `jack_request` cannot forge an encrypted session. The listener parts inside
  `shamir-server` are covered by a seeded random test there (`refusal_tests.rs`).

Narrow these when the behaviour behind them changes.

## Repeating a crash

The failed job uploads `fuzz-crash-<target>` with the input and `repeat.txt`,
which names the commit and the command:

```
cd tools/fuzz
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER=env \
  cargo fuzz run --fuzz-dir . <target> artifacts/<target>/<file>
```

The variable gets past the test-runner guard of `.cargo/config.toml`. Running
this locally is subject to the build policy of `CLAUDE.md`. After the repair,
add the input to `tools/fuzz/seeds/<target>/` so pull requests keep it.

## Adding a target

1. A module with `check(&[u8]) -> bool` in `shamir-fuzz-checks` (`true` when the
   parser accepted the input).
2. Its test and name in `src/tests/seed_tests.rs`.
3. At least one accepted seed in `tools/fuzz/seeds/<target>/` (up to about
   200 KB per target).
4. A file under `tools/fuzz/fuzz_targets/` and its `[[bin]]` in
   `tools/fuzz/Cargo.toml`.
5. The name in the `target` choices of the workflow.
