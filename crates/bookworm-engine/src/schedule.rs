//! The daily schedule and catch-up snapshots (SN-1, AG-5; engine protocol,
//! "Schedule").
//!
//! Everything here is a pure function of the snapshot time, a time zone
//! and the times given, so tests can pin "now" and the zone, across a
//! daylight saving change too.
//!
//! - A project is due daily at its snapshot time, in local time.
//! - On a regular check, one that follows the previous check within
//!   [`MAX_CHECK_GAP`], a project whose due time passed since the previous
//!   check gets its daily snapshot.
//! - At start, or after a long gap between checks, as after sleep, a
//!   project whose last daily or catch-up snapshot is older than its most
//!   recent due time gets one catch-up snapshot, however many days were
//!   missed.
//!
//! A local time that a daylight saving change skips is taken as the same
//! time after the change (02:30 becomes 03:30). One that happens twice is
//! taken the first time.

use bookworm_project::SnapshotTime;
use bookworm_store::Trigger;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// The longest gap between two checks that still counts as regular. The
/// engine checks once a minute; a longer gap means it was asleep or
/// stopped, and missed due times become a catch-up.
pub const MAX_CHECK_GAP: SignedDuration = SignedDuration::from_secs(5 * 60);

/// When a project with this snapshot time is due on a local date.
pub fn due_on(date: Date, time: SnapshotTime, tz: &TimeZone) -> Timestamp {
    let local = date.at(time.hour() as i8, time.minute() as i8, 0, 0);
    // "Compatible" disambiguation: a skipped time moves forward by the
    // gap, a repeated time is taken the first time. It fails only at the
    // ends of jiff's range of years.
    tz.to_timestamp(local).unwrap_or(Timestamp::MAX)
}

/// The most recent due time at or before `now`.
pub fn latest_due(time: SnapshotTime, tz: &TimeZone, now: Timestamp) -> Timestamp {
    let today = tz.to_datetime(now).date();
    let due = due_on(today, time, tz);
    if due <= now {
        return due;
    }
    match today.yesterday() {
        Ok(yesterday) => due_on(yesterday, time, tz),
        Err(_) => Timestamp::MIN,
    }
}

/// The first due time after `now`.
pub fn next_due(time: SnapshotTime, tz: &TimeZone, now: Timestamp) -> Timestamp {
    let today = tz.to_datetime(now).date();
    let due = due_on(today, time, tz);
    if due > now {
        return due;
    }
    match today.tomorrow() {
        Ok(tomorrow) => due_on(tomorrow, time, tz),
        Err(_) => Timestamp::MAX,
    }
}

/// Which scheduled snapshot, if any, a project needs at this check.
///
/// - `last_check`: the time of the previous check; None at start.
/// - `last_run`: when the project's last daily or catch-up snapshot ran,
///   or, if it never had one, when the project was added. A project added
///   after a due time does not catch up on it.
pub fn scheduled_trigger(
    time: SnapshotTime,
    tz: &TimeZone,
    now: Timestamp,
    last_check: Option<Timestamp>,
    last_run: Timestamp,
) -> Option<Trigger> {
    let due = latest_due(time, tz, now);
    if last_run >= due {
        return None;
    }
    match last_check {
        Some(check) if check <= now && now.duration_since(check) <= MAX_CHECK_GAP => {
            // A due time that passed since the previous check. One that
            // passed earlier and was missed waits for the next start.
            (due > check).then_some(Trigger::Daily)
        }
        _ => Some(Trigger::CatchUp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Poland: CET, and CEST from the last Sunday of March (02:00 to 03:00)
    /// to the last Sunday of October (03:00 back to 02:00). A POSIX rule
    /// needs no time zone database, so the tests run anywhere.
    fn warsaw() -> TimeZone {
        TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").expect("a POSIX time zone")
    }

    fn at(text: &str) -> Timestamp {
        text.parse().expect("an RFC 3339 time")
    }

    fn time(text: &str) -> SnapshotTime {
        text.parse().expect("HH:MM")
    }

    fn date(text: &str) -> Date {
        text.parse().expect("a date")
    }

    #[test]
    fn due_times_follow_local_time_across_daylight_saving() {
        let tz = warsaw();
        let eight = time("08:00");
        // Winter: UTC+1. Summer: UTC+2.
        assert_eq!(due_on(date("2026-03-28"), eight, &tz), at("2026-03-28T07:00:00Z"));
        assert_eq!(due_on(date("2026-03-29"), eight, &tz), at("2026-03-29T06:00:00Z"));
        assert_eq!(due_on(date("2026-10-24"), eight, &tz), at("2026-10-24T06:00:00Z"));
        assert_eq!(due_on(date("2026-10-25"), eight, &tz), at("2026-10-25T07:00:00Z"));
        // 02:30 does not exist on 2026-03-29: it becomes 03:30 CEST.
        assert_eq!(
            due_on(date("2026-03-29"), time("02:30"), &tz),
            at("2026-03-29T01:30:00Z")
        );
        // 02:30 happens twice on 2026-10-25: the first, in CEST, counts.
        assert_eq!(
            due_on(date("2026-10-25"), time("02:30"), &tz),
            at("2026-10-25T00:30:00Z")
        );
    }

    #[test]
    fn next_and_latest_due() {
        let tz = warsaw();
        let eight = time("08:00");
        // Saturday before the change, 13:00 local.
        let now = at("2026-03-28T12:00:00Z");
        assert_eq!(latest_due(eight, &tz, now), at("2026-03-28T07:00:00Z"));
        // Sunday's 08:00 is already summer time: 23 hours later.
        assert_eq!(next_due(eight, &tz, now), at("2026-03-29T06:00:00Z"));
        // Exactly at the due time it is the latest, and the next is a day on.
        let due = at("2026-12-10T07:00:00Z");
        assert_eq!(latest_due(eight, &tz, due), due);
        assert_eq!(next_due(eight, &tz, due), at("2026-12-11T07:00:00Z"));
        // Before today's due time, the latest is yesterday's.
        let early = at("2026-12-10T05:00:00Z");
        assert_eq!(latest_due(eight, &tz, early), at("2026-12-09T07:00:00Z"));
        assert_eq!(next_due(eight, &tz, early), due);
        // Midnight snapshots, and a UTC zone.
        let midnight = time("00:00");
        assert_eq!(next_due(midnight, &TimeZone::UTC, early), at("2026-12-11T00:00:00Z"));
        assert_eq!(latest_due(midnight, &TimeZone::UTC, early), at("2026-12-10T00:00:00Z"));
        // Across the autumn change: 08:00 CEST, then 08:00 CET 25 hours on.
        let saturday = at("2026-10-24T10:00:00Z");
        assert_eq!(next_due(eight, &tz, saturday), at("2026-10-25T07:00:00Z"));
    }

    #[test]
    fn daily_snapshots_on_regular_checks() {
        let tz = warsaw();
        let eight = time("08:00");
        let yesterday = at("2026-12-09T07:00:30Z");
        // The check at 08:00:20 local follows the one at 07:59:20.
        let check = at("2026-12-10T06:59:20Z");
        let now = at("2026-12-10T07:00:20Z");
        assert_eq!(
            scheduled_trigger(eight, &tz, now, Some(check), yesterday),
            Some(Trigger::Daily)
        );
        // The minute before, nothing was due.
        assert_eq!(
            scheduled_trigger(eight, &tz, check, Some(at("2026-12-10T06:58:20Z")), yesterday),
            None
        );
        // The minute after, the daily snapshot has run.
        let ran = at("2026-12-10T07:00:40Z");
        assert_eq!(
            scheduled_trigger(eight, &tz, at("2026-12-10T07:01:20Z"), Some(now), ran),
            None
        );
        // While it is still queued, the next check does not ask again.
        assert_eq!(
            scheduled_trigger(eight, &tz, at("2026-12-10T07:01:20Z"), Some(now), yesterday),
            None
        );
    }

    #[test]
    fn one_catch_up_at_start_or_after_a_gap() {
        let tz = warsaw();
        let eight = time("08:00");
        let now = at("2026-12-10T09:00:00Z");
        // Three days asleep: one catch-up, not three dailies.
        let long_ago = at("2026-12-07T07:00:10Z");
        assert_eq!(
            scheduled_trigger(eight, &tz, now, None, long_ago),
            Some(Trigger::CatchUp)
        );
        let before_sleep = at("2026-12-07T21:00:00Z");
        assert_eq!(
            scheduled_trigger(eight, &tz, now, Some(before_sleep), long_ago),
            Some(Trigger::CatchUp)
        );
        // A gap just over the limit is a catch-up too.
        let gap = now - MAX_CHECK_GAP - SignedDuration::from_secs(1);
        assert_eq!(
            scheduled_trigger(eight, &tz, now, Some(gap), long_ago),
            Some(Trigger::CatchUp)
        );
        // Nothing to catch up when today's snapshot ran, or when the
        // project was added after today's due time.
        let today = at("2026-12-10T07:00:05Z");
        assert_eq!(scheduled_trigger(eight, &tz, now, None, today), None);
        let added = at("2026-12-10T08:30:00Z");
        assert_eq!(scheduled_trigger(eight, &tz, now, None, added), None);
        // Before today's due time, yesterday's counts.
        let early = at("2026-12-10T05:00:00Z");
        let day_before = at("2026-12-08T07:00:00Z");
        assert_eq!(
            scheduled_trigger(eight, &tz, early, None, day_before),
            Some(Trigger::CatchUp)
        );
        let yesterday = at("2026-12-09T07:00:00Z");
        assert_eq!(scheduled_trigger(eight, &tz, early, None, yesterday), None);
        // A clock that went backwards is treated as a start.
        let future_check = at("2026-12-10T10:00:00Z");
        assert_eq!(
            scheduled_trigger(eight, &tz, now, Some(future_check), long_ago),
            Some(Trigger::CatchUp)
        );
    }

    #[test]
    fn a_catch_up_across_the_spring_change() {
        let tz = warsaw();
        let eight = time("08:00");
        // Last ran Saturday 08:00 CET; the engine starts Sunday 07:30 CEST,
        // before Sunday's due time, so Saturday's run is recent enough.
        let saturday = at("2026-03-28T07:00:10Z");
        let sunday_early = at("2026-03-29T05:30:00Z");
        assert_eq!(scheduled_trigger(eight, &tz, sunday_early, None, saturday), None);
        // At 08:30 CEST it is due: 08:00 CEST is 06:00 UTC.
        let sunday = at("2026-03-29T06:30:00Z");
        assert_eq!(
            scheduled_trigger(eight, &tz, sunday, None, saturday),
            Some(Trigger::CatchUp)
        );
        // On a regular check, Sunday's daily comes at 06:00 UTC.
        assert_eq!(
            scheduled_trigger(
                eight,
                &tz,
                at("2026-03-29T06:00:30Z"),
                Some(at("2026-03-29T05:59:30Z")),
                saturday
            ),
            Some(Trigger::Daily)
        );
    }
}
