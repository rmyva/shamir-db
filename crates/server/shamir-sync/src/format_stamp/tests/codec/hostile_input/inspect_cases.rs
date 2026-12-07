//! Hostile inputs for `io::inspect`, the file entry of the stamp surface.
//!
//! Every case asserts the typed `StampState`, runs under the 2-second
//! watchdog, and checks that the inspection wrote nothing (directory
//! snapshot identical before and after).

use std::fs;

use crate::format_stamp::codec::{
    HEADER_LEN, MAX_BODY_LEN, STAMP_FILE_NAME, STAMP_LAYOUT_VERSION, TRAILER_LEN,
};
use crate::format_stamp::model::CorruptKind;
use crate::format_stamp::tests::codec::hostile_input::{frame_util, rng, watch};
use crate::format_stamp::tests::support::dir_snapshot::DirSnapshot;
use crate::format_stamp::tests::support::stamp_fixture::{
    add_leftover_tmp, temp_dir, write_stamp_with_epoch,
};
use crate::format_stamp::StampState;

#[test]
fn hostile_inspect_valid_stamp_decodes_producer_values() {
    let dir = temp_dir();
    write_stamp_with_epoch(dir.path(), 5);
    let before = DirSnapshot::take(dir.path());
    let path = dir.path().to_path_buf();
    let input = fs::read(path.join(STAMP_FILE_NAME)).expect("read producer stamp");
    watch::run_case("valid stamp decodes producer values", &input, move || {
        match crate::format_stamp::inspect(&path) {
            StampState::Valid(stamp) => {
                assert_eq!(stamp.format_epoch(), 5, "decoded value mismatch")
            }
            other => panic!("case valid stamp: want Valid, got {other:?}"),
        }
    });
    before.assert_unchanged(dir.path());
}

#[test]
fn hostile_inspect_absent_and_leftover_tmp_are_typed() {
    let dir = temp_dir();
    let path = dir.path().to_path_buf();
    // Subcase 1: absent stamp. Snapshot before, inspect, snapshot after.
    let before_absent = DirSnapshot::take(dir.path());
    watch::run_case("absent stamp", &[], {
        let path = path.clone();
        move || {
            assert_eq!(
                crate::format_stamp::inspect(&path),
                StampState::Absent {
                    leftover_tmp: false
                },
                "case absent stamp: empty dir must be Absent"
            );
        }
    });
    before_absent.assert_unchanged(dir.path());
    // Subcase 2: leftover tmp, created before the second snapshot.
    add_leftover_tmp(&path);
    let before_leftover = DirSnapshot::take(dir.path());
    watch::run_case("absent stamp with leftover tmp", &[], move || {
        assert_eq!(
            crate::format_stamp::inspect(&path),
            StampState::Absent { leftover_tmp: true },
            "case absent stamp with leftover tmp: leftover tmp must be reported"
        );
    });
    before_leftover.assert_unchanged(dir.path());
}

#[test]
fn hostile_inspect_junk_file_refusal_writes_nothing() {
    let dir = temp_dir();
    let junk = rng::XorShift64::new(rng::JUNK_SEED).take(200);
    fs::write(dir.path().join(STAMP_FILE_NAME), &junk).expect("write junk stamp");
    let before = DirSnapshot::take(dir.path());
    let path = dir.path().to_path_buf();
    watch::run_case("junk stamp refusal", &junk, move || {
        assert_eq!(
            crate::format_stamp::inspect(&path),
            StampState::Corrupt {
                kind: CorruptKind::BadMagic
            },
            "case junk stamp: junk stamp must be BadMagic"
        );
    });
    before.assert_unchanged(dir.path());
}

/// `inspect` bounds its read: a file far above the layout-1 frame cap is
/// never buffered whole (io/inspect.rs reads at most one frame plus one
/// byte). The allocation probe (test-only helpers in hostile_input::watch)
/// proves the bytes allocated around the synchronous `inspect` call stay
/// below the file size, and the classification is only BadMagic. The file is
/// 16 caps long because the probe counts every growth reallocation of the
/// read buffer (about 4 caps in total on Windows), so a smaller file would
/// measure the allocator's growth policy instead of the bound.
#[test]
fn hostile_inspect_bounds_the_read_far_above_the_cap() {
    let dir = temp_dir();
    let size = MAX_BODY_LEN * 16 + 100;
    let junk = vec![0xffu8; size];
    fs::write(dir.path().join(STAMP_FILE_NAME), &junk).expect("write oversized stamp");
    let before = DirSnapshot::take(dir.path());
    let path = dir.path().to_path_buf();
    let label = format!("all-ff stamp file of {size} bytes");
    let case_label = label.clone();
    watch::run_case(&label, &junk, move || {
        let guard = watch::alloc_arm(); // setup (snapshot, file) already done
        let state = crate::format_stamp::inspect(&path);
        let used = watch::alloc_bytes_armed();
        drop(guard); // stop counting before asserting
        assert_eq!(
            state,
            StampState::Corrupt {
                kind: CorruptKind::BadMagic
            },
            "case {case_label}: oversized all-ff stamp must be BadMagic"
        );
        assert!(
            used < u64::try_from(size).expect("file size fits u64"),
            "case {case_label}: inspect allocated {used} bytes for a file of {size}; \
             the read must be bounded below the file size"
        );
    });
    before.assert_unchanged(dir.path());
}

/// RED ORACLE (suspected production defect, kept red on purpose): the frame
/// is resealed with a valid digest over a valid producer-derived JSON body
/// above MAX_BODY_LEN, so the checksum passes and the decoder would parse a
/// body above the documented cap. Production must reject it with
/// `Corrupt(BadBody)` from the cap check before the body is used; today it
/// accepts the frame instead, so this test fails in CI until the cap is
/// enforced. The refusal must write nothing.
#[test]
fn hostile_inspect_oversized_declared_body_is_refused_and_writes_nothing() {
    let dir = temp_dir();
    let body = frame_util::oversized_valid_stamp_body(1);
    assert!(body.len() > MAX_BODY_LEN, "oracle body must exceed the cap");
    let frame = frame_util::frame_with(
        &body,
        STAMP_LAYOUT_VERSION,
        1,
        frame_util::u32_len(body.len()),
    );
    assert_eq!(
        frame.len(),
        HEADER_LEN + body.len() + TRAILER_LEN,
        "frame layout must be header + body + trailer"
    );
    fs::write(dir.path().join(STAMP_FILE_NAME), &frame).expect("write oversized frame");
    let before = DirSnapshot::take(dir.path());
    let path = dir.path().to_path_buf();
    watch::run_case("oversized declared body", &frame, move || {
        assert_eq!(
            crate::format_stamp::inspect(&path),
            StampState::Corrupt {
                kind: CorruptKind::BadBody
            },
            "oversized declared body above MAX_BODY_LEN must be refused as BadBody"
        );
    });
    before.assert_unchanged(dir.path());
}

#[test]
fn hostile_inspect_newer_layout_file_reports_header_fields() {
    let dir = temp_dir();
    let body = frame_util::stamp_body(1);
    let frame = frame_util::frame_with(
        &body,
        STAMP_LAYOUT_VERSION + 1,
        1,
        frame_util::u32_len(body.len()),
    );
    fs::write(dir.path().join(STAMP_FILE_NAME), &frame).expect("write newer layout");
    let before = DirSnapshot::take(dir.path());
    let path = dir.path().to_path_buf();
    watch::run_case("newer layout refusal", &frame, move || {
        assert_eq!(
            crate::format_stamp::inspect(&path),
            StampState::NewerLayout {
                layout: STAMP_LAYOUT_VERSION + 1,
                epoch: 1
            },
            "case newer layout: newer layout must surface header fields"
        );
    });
    before.assert_unchanged(dir.path());
}
