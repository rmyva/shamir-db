**Lane 10 - CI repair for the bincode to postcard migration (PR 709, branch postcard-int-2210, task #2208).** The upstream CI `cargo test lib (ubuntu-latest)` ran 12570 tests: 11 failed, all in tests and fixtures touched by the migration (lanes 0-9 are merged in your base; read the new codecs of each family FIRST: `shamir-types` postcard helper, `shamir-wal` v4 entry, `shamir-index-core` MetaEnvelope `SDP1`, `shamir-index` `durable_family` frames `SDBI`, `shamir-engine-table` `record_counter` `SHCT` / shadow log / interner, `shamir-vector` `SV*1` frames). Build every fixture byte from the REAL encoders or from fixed arrays; do not hand-guess formats. Find, per failing test, whether the TEST expectation is stale (most likely) or the production code has a real defect (then fix production with the narrowest change and say so loudly).

Hints already visible: (a) `payload_stays_messagepack_under_the_sdp1_envelope` decodes the payload region as plain MessagePack but the SDP1 payload is postcard - the test premise changed (assert the new truth: envelope header, postcard payload round-trip, and that it is NOT MessagePack-framed any more, or delete the test if it asserts a retired property and cover the same intent elsewhere). (b) `corrupt_entry_refuses_and_keeps_cursor` expects shadow-log version byte 1, the writer now emits 2. (c) `oversize_count_blob_is_refused_before_decode`: the refusal for an oversize counter blob must name the decode budget, but postcard reports trailing bytes first - check the production order in `record_counter.rs` (size check must precede decode) and the test's blob. (d) `hostile_sorted_defs_accepted_seed_roundtrip` and the other shamir-index tests locate fields by fixed offsets of the old bincode layout: derive offsets from the real encoder output or re-pin them. (e) `batch_admission_tests` in shamir-server compute exact encoded sizes of WAL entries with table token 0 and fixed-width integers; postcard encodes u64 as a varint (a real table token is a 64-bit hash, up to 10 bytes): use the real token (`shamir_db::engine::table::table_token_for`) or recompute thresholds from the real `WalEntryV2::encoded_len`, never from a model. (f) `dump_largest_allocation_is_bounded_and_old_read_exceeds_it` (shamir-vector): the "old read exceeds the bound" premise was built on bincode vectors; re-derive from the real SV*1 frame. (g) two shamir-wal `segment_set_tests` (torn tail / truncate with sealed present) probably size segments by bincode byte counts: recompute segment sizing from the real v4 entry length.

Rules: no builds, tests, npm or cargo run (CI is the only runner); only edit files; NEVER git reset/checkout/clean/stash/restore/rm or any git mutation, the orchestrator commits; rustfmt --edition 2021 on changed files and `python -I scripts/ci/check_layout.py` are allowed; no new dependencies/versions; no new `#[allow]`; layout limits (<=1000 lines/file, <=7 entries/folder); never weaken an assertion's meaning or widen a bound to pass. Report per failing test: root cause with file and line, what you changed, and anything you could not verify without a compiler.

Failing tests with CI output (verbatim, backtrace noise removed):

        FAIL [   0.225s] (  624/12570) shamir-db shamir_db::shamir_db::seed::tests::records_codec_tests::payload_stays_messagepack_under_the_sdp1_envelope
  stdout ───

    running 1 test
    test shamir_db::shamir_db::seed::tests::records_codec_tests::payload_stays_messagepack_under_the_sdp1_envelope ... FAILED

    failures:

    failures:
        shamir_db::shamir_db::seed::tests::records_codec_tests::payload_stays_messagepack_under_the_sdp1_envelope

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 762 filtered out; finished in 0.20s
    
  stderr ───

    thread 'shamir_db::shamir_db::seed::tests::records_codec_tests::payload_stays_messagepack_under_the_sdp1_envelope' (9603) panicked at crates/engine/shamir-db/src/shamir_db/shamir_db/seed/tests/records_codec_tests.rs:48:40:
    payload region must be plain MessagePack: Syntax("invalid type: integer `9`, expected a sequence")
    stack backtrace:
                 at ./src/shamir_db/shamir_db/seed/tests/records_codec_tests.rs:48:40
                 at ./src/shamir_db/shamir_db/seed/tests/records_codec_tests.rs:31:55
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.


=====
        FAIL [   0.433s] ( 3809/12570) shamir-engine-table table_manager::migration::coordinator::hostile_input::replay_cursor_tests::corrupt_entry_refuses_and_keeps_cursor
  stdout ───

    running 1 test
    test table_manager::migration::coordinator::hostile_input::replay_cursor_tests::corrupt_entry_refuses_and_keeps_cursor ... FAILED

    failures:

    failures:
        table_manager::migration::coordinator::hostile_input::replay_cursor_tests::corrupt_entry_refuses_and_keeps_cursor

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 573 filtered out; finished in 0.39s
    
  stderr ───

    thread 'hostile-cursor_corrupt' (33275) panicked at crates/engine/shamir-engine-table/src/table_manager/migration/coordinator/hostile_input/replay_cursor_tests.rs:189:13:
    assertion `left == right` failed: captured producer bytes must carry the shadow-log version byte
      left: 2
     right: 1
    stack backtrace:
                 at ./src/table_manager/migration/coordinator/hostile_input/replay_cursor_tests.rs:189:13
                 at ./src/table_manager/migration/coordinator/hostile_input/replay_cursor_tests.rs:137:12
                 at ./src/table_manager/migration/coordinator/hostile_input/watchdog.rs:26:13
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.

    thread 'table_manager::migration::coordinator::hostile_input::replay_cursor_tests::corrupt_entry_refuses_and_keeps_cursor' (33274) panicked at crates/engine/shamir-engine-table/src/table_manager/migration/coordinator/hostile_input/watchdog.rs:31:9:
    WATCHDOG EXPIRY (2s) in case 'cursor_corrupt'; len=0; hex(head)=
    stack backtrace:
                 at ./src/table_manager/migration/coordinator/hostile_input/watchdog.rs:31:9
                 at ./sr

=====
        FAIL [   0.358s] ( 4267/12570) shamir-engine-table tests::table_core::manager::record_counter_tests::oversize_count_blob_is_refused_before_decode
  stdout ───

    running 1 test
    test tests::table_core::manager::record_counter_tests::oversize_count_blob_is_refused_before_decode ... FAILED

    failures:

    failures:
        tests::table_core::manager::record_counter_tests::oversize_count_blob_is_refused_before_decode

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 573 filtered out; finished in 0.33s
    
  stderr ───

    thread 'tests::table_core::manager::record_counter_tests::oversize_count_blob_is_refused_before_decode' (34905) panicked at crates/engine/shamir-engine-table/src/tests/table_core/manager/record_counter_tests.rs:561:5:
    refusal must name the decode budget, got: Codec error: record counter decode failed: Failed to decode postcard data: 27 trailing byte(s) after the value
    stack backtrace:
                 at ./src/tests/table_core/manager/record_counter_tests.rs:561:5
                 at ./src/tests/table_core/manager/record_counter_tests.rs:564:6
                 at ./src/tests/table_core/manager/record_counter_tests.rs:555:56
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.


=====
        FAIL [   0.253s] ( 4890/12570) shamir-index base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_accepted_seed_roundtrip
  stdout ───

    running 1 test
    test base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_accepted_seed_roundtrip ... FAILED

    failures:

    failures:
        base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_accepted_seed_roundtrip

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 550 filtered out; finished in 0.24s
    
  stderr ───

    thread 'sorted defs accepted-seed control roundtrip' (41060) panicked at crates/index/shamir-index/src/base_index/sorted_index_manager/tests/hostile_input/defs_tests.rs:84:9:
    assertion `left == right` failed: ready_at_version not where the encoder puts it; input 53444249040101100120010101610701
      left: 97
     right: 7
    stack backtrace:
                 at ./src/base_index/sorted_index_manager/tests/hostile_input/defs_tests.rs:84:9
                 at ./src/base_index/sorted_index_manager/tests/hostile_input/support.rs:116:26
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.

    thread 'base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_accepted_seed_roundtrip' (41059) panicked at crates/index/shamir-index/src/base_index/sorted_index_manager/tests/hostile_input/support.rs:141:20:
    case sorted defs accepted-seed control roundtrip panicked: assertion `left == right` failed: ready_at_version not where the encoder puts it; input 53444249040101100120010101610701
      left: 97
     right: 7
    stack backtrace:
                 at ./src/base_index/sorted_index_manager/tests/hostile_input

=====
        FAIL [   0.215s] ( 4911/12570) shamir-index base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_damaged_state_tag_refused
  stdout ───

    running 1 test
    test base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_damaged_state_tag_refused ... FAILED

    failures:

    failures:
        base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_damaged_state_tag_refused

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 550 filtered out; finished in 0.20s
    
  stderr ───

    thread 'damaged state tag must be refused' (41068) panicked at crates/index/shamir-index/src/base_index/sorted_index_manager/tests/hostile_input/defs_tests.rs:295:9:
    assertion `left == right` failed: Building tag not where the encoder puts it; input 53444249040101100120010101610701
      left: 7
     right: 1
    stack backtrace:
                 at ./src/base_index/sorted_index_manager/tests/hostile_input/defs_tests.rs:295:9
                 at ./src/base_index/sorted_index_manager/tests/hostile_input/support.rs:116:26
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.

    thread 'base_index::sorted_index_manager::tests::hostile_input::defs_tests::hostile_sorted_defs_damaged_state_tag_refused' (41067) panicked at crates/index/shamir-index/src/base_index/sorted_index_manager/tests/hostile_input/support.rs:141:20:
    case damaged state tag must be refused panicked: assertion `left == right` failed: Building tag not where the encoder puts it; input 53444249040101100120010101610701
      left: 7
     right: 1
    stack backtrace:
                 at ./src/base_index/sorted_index_manager/tests/hostile_input/support.rs:141:20
 

=====
        FAIL [   0.252s] ( 5065/12570) shamir-index base_index::tests::hostile_input::decode_op_status_hostile_tests::hostile_ddl_op_status_wrong_version_bytes
  stdout ───

    running 1 test
    test base_index::tests::hostile_input::decode_op_status_hostile_tests::hostile_ddl_op_status_wrong_version_bytes ... FAILED

    failures:

    failures:
        base_index::tests::hostile_input::decode_op_status_hostile_tests::hostile_ddl_op_status_wrong_version_bytes

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 550 filtered out; finished in 0.23s
    
  stderr ───

    thread 'wrong version byte is a typed Codec refusal' (41936) panicked at crates/index/shamir-index/src/base_index/tests/hostile_input/decode_op_status_hostile_tests.rs:285:26:
    version 0x02 accepted as Some(DdlOpStatus { op_id: RecordId(8DfbjXLth7APvt3qQPgtf), kind: Other { description: "x" }, state: Succeeded { completed_at: 1700000000000 } })
    stack backtrace:
                 at ./src/base_index/tests/hostile_input/decode_op_status_hostile_tests.rs:285:26
                 at ./src/base_index/tests/hostile_input/decode_op_status_hostile_tests.rs:129:26
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.

    thread 'base_index::tests::hostile_input::decode_op_status_hostile_tests::hostile_ddl_op_status_wrong_version_bytes' (41935) panicked at crates/index/shamir-index/src/base_index/tests/hostile_input/decode_op_status_hostile_tests.rs:138:20:
    case wrong version byte is a typed Codec refusal panicked
    stack backtrace:
                 at ./src/base_index/tests/hostile_input/decode_op_status_hostile_tests.rs:138:20
                 at ./src/base_index/tests/hostile_input/decode_op_status_hostile_tests.rs:270:5
                 at ./s

=====
        FAIL [   0.492s] ( 7850/12570) shamir-server boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::batch_of_65504_byte_bodies_splits_before_row_512
  stdout ───

    running 1 test
    test boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::batch_of_65504_byte_bodies_splits_before_row_512 ... FAILED

    failures:

    failures:
        boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::batch_of_65504_byte_bodies_splits_before_row_512

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 1320 filtered out; finished in 0.46s
    
  stderr ───

    thread 'boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::batch_of_65504_byte_bodies_splits_before_row_512' (71740) panicked at crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_import/load/tests/batch_admission_tests.rs:125:5:
    assertion `left == right` failed
      left: 0
     right: 1
    stack backtrace:
                 at ./src/boot/config/diagnostics/logical/logical_import/load/tests/batch_admission_tests.rs:125:5
                 at ./src/boot/config/diagnostics/logical/logical_import/load/tests/batch_admission_tests.rs:103:54
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.


=====
        FAIL [   0.477s] ( 7851/12570) shamir-server boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::counted_entry_operations_split_before_row_512
  stdout ───

    running 1 test
    test boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::counted_entry_operations_split_before_row_512 ... FAILED

    failures:

    failures:
        boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::counted_entry_operations_split_before_row_512

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 1320 filtered out; finished in 0.45s
    
  stderr ───

    thread 'boot::config::diagnostics::logical::logical_import::load::tests::batch_admission_tests::counted_entry_operations_split_before_row_512' (71762) panicked at crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_import/load/tests/batch_admission_tests.rs:134:5:
    assertion failed: rows_512 > CAP
    stack backtrace:
                 at ./src/boot/config/diagnostics/logical/logical_import/load/tests/batch_admission_tests.rs:134:5
                 at ./src/boot/config/diagnostics/logical/logical_import/load/tests/batch_admission_tests.rs:130:51
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.


=====
        FAIL [  13.310s] (11761/12570) shamir-vector snapshot::tests::streaming_acceptance::memory::dump_largest_allocation_is_bounded_and_old_read_exceeds_it
  stdout ───

    running 1 test
    test snapshot::tests::streaming_acceptance::memory::dump_largest_allocation_is_bounded_and_old_read_exceeds_it ... FAILED

    failures:

    failures:
        snapshot::tests::streaming_acceptance::memory::dump_largest_allocation_is_bounded_and_old_read_exceeds_it

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 315 filtered out; finished in 13.23s
    
  stderr ───

    thread 'snapshot::tests::streaming_acceptance::memory::dump_largest_allocation_is_bounded_and_old_read_exceeds_it' (301196) panicked at crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/memory.rs:164:5:
    largest successful allocation 2097152 exceeds 1310720
    stack backtrace:
                 at ./src/snapshot/tests/streaming_acceptance/memory.rs:164:5
                 at ./src/snapshot/tests/streaming_acceptance/memory.rs:168:93
                 at ./src/snapshot/tests/streaming_acceptance/memory.rs:136:70
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.


=====
        FAIL [   0.087s] (12019/12570) shamir-wal tests::segment_set::segment_set_tests::torn_tail_only_on_active_sealed_intact
  stdout ───

    running 1 test
    test tests::segment_set::segment_set_tests::torn_tail_only_on_active_sealed_intact ... FAILED

    failures:

    failures:
        tests::segment_set::segment_set_tests::torn_tail_only_on_active_sealed_intact

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 188 filtered out; finished in 0.08s
    
  stderr ───

    thread 'tests::segment_set::segment_set_tests::torn_tail_only_on_active_sealed_intact' (320519) panicked at crates/storage/shamir-wal/src/tests/segment_set/segment_set_tests.rs:412:5:
    test threshold assumption broke: frame=47
    stack backtrace:
                 at ./src/tests/segment_set/segment_set_tests.rs:412:5
                 at ./src/tests/segment_set/segment_set_tests.rs:482:6
                 at ./src/tests/segment_set/segment_set_tests.rs:399:50
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.


=====
        FAIL [   0.102s] (12021/12570) shamir-wal tests::segment_set::segment_set_tests::truncate_keeps_active_with_sealed_present
  stdout ───

    running 1 test
    test tests::segment_set::segment_set_tests::truncate_keeps_active_with_sealed_present ... FAILED

    failures:

    failures:
        tests::segment_set::segment_set_tests::truncate_keeps_active_with_sealed_present

    test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 188 filtered out; finished in 0.09s
    
  stderr ───

    thread 'tests::segment_set::segment_set_tests::truncate_keeps_active_with_sealed_present' (320527) panicked at crates/storage/shamir-wal/src/tests/segment_set/segment_set_tests.rs:185:5:
    test threshold assumption broke: frame=47
    stack backtrace:
                 at ./src/tests/segment_set/segment_set_tests.rs:185:5
                 at ./src/tests/segment_set/segment_set_tests.rs:210:6
                 at ./src/tests/segment_set/segment_set_tests.rs:174:53
    note: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
