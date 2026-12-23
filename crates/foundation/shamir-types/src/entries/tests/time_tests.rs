use crate::time::{unix_millis, unix_nanos};

#[test]
fn system_time_zone_is_resolvable_not_utc_fallback() {
    // On a UTC runner the wrapper cannot distinguish the system zone from a
    // UTC fallback; try_system() is the suite's explicit fallback detection.
    assert!(jiff::tz::TimeZone::try_system().is_ok());

    let instant = jiff::Timestamp::from_second(1_700_000_000).unwrap();
    let fixed_eastern = jiff::tz::TimeZone::fixed(jiff::tz::offset(-5));
    // 22:13:20Z minus five hours is 17:13:20, i.e. minute 17*60+13.
    assert_eq!(
        super::super::time::minute_of_day_in(instant, &fixed_eastern),
        17 * 60 + 13
    );
    let utc = jiff::tz::TimeZone::fixed(jiff::tz::offset(0));
    assert_eq!(
        super::super::time::minute_of_day_in(instant, &utc),
        22 * 60 + 13
    );

    let system_zone = jiff::tz::TimeZone::system();
    let system_zoned = instant.to_zoned(system_zone.clone());
    let fixed_system = jiff::tz::TimeZone::fixed(
        jiff::tz::Offset::from_seconds(system_zoned.offset().seconds()).unwrap(),
    );
    assert_eq!(
        super::super::time::minute_of_day_in(instant, &system_zone),
        super::super::time::minute_of_day_in(instant, &fixed_system)
    );

    let before = jiff::Timestamp::now();
    let before_expected =
        super::super::time::minute_of_day_in(before, &jiff::tz::TimeZone::system());
    let actual = crate::time::local_minute_of_day();
    let after = jiff::Timestamp::now();
    let after_expected = super::super::time::minute_of_day_in(after, &jiff::tz::TimeZone::system());
    assert!(actual == before_expected || actual == after_expected);
}

#[test]
fn unix_millis_is_plausible_wall_clock() {
    // 2023-11-14T22:13:20Z in ms — any correct clock reads well past this.
    assert!(unix_millis() > 1_700_000_000_000);
}

#[test]
fn unix_nanos_agrees_with_unix_millis() {
    let ms = unix_millis();
    let ns = unix_nanos();
    let ns_as_ms = ns / 1_000_000;
    let diff = ns_as_ms.abs_diff(ms);
    assert!(
        diff <= 1000,
        "unix_nanos() and unix_millis() diverged by {diff}ms (ns={ns}, ms={ms})"
    );
}
