//! BIN-6: the clock was wrong when something went to the Safe Bin and is put right later. What
//! then looks due stays 7 days more, so that its days are not cut to hours without a word. A
//! server that is often off for days comes to the end of that wait too.

mod common;
#[path = "common/safe.rs"]
mod fix;

use common::*;
use fix::*;
use std::sync::Arc;
use tidydrive::config::Config;
use tidydrive::safe::clock::FakeClock;
use tidydrive::safe::plan::Ask;
use tidydrive::safe::{Engine, Who};

const DAY: i64 = 86_400;
const HOUR: i64 = 3600;

/// "Old/<name>" went to the Safe Bin for `days`, by the clock as it stands.
fn bin(place: &Place, config: &Config, engine: &Engine, name: &str, days: i64) {
    let content = noise(name.len() as u64, 3000);
    place.put(&format!("Keep/{name}"), &content);
    place.put(&format!("Old/{name}"), &content);
    let conn = place.scan(config);
    let plan = engine.plan(&conn, &Who::Owner, &Ask::Sure, days);
    let plan = plan
        .or_else(|_| engine.plan(&conn, &Who::Owner, &Ask::Probably, days))
        .unwrap();
    let out = engine
        .run(&conn, &Who::Owner, &plan.id, &plan.body.button)
        .unwrap();
    assert_eq!(out.moved_items, 1, "{out:?}");
}

/// One item binned while the clock stood at `at`, after the round the program makes at its start.
fn binned_at(at: i64, days: i64) -> (Place, Config, Engine, Arc<FakeClock>) {
    let place = Place::new();
    let config = place.config(&safety_extra(""));
    let conn = place.scan(&config);
    drop(conn);
    let (engine, clock) = engine(&config);
    clock.set(at);
    engine.purge_due().unwrap();
    bin(&place, &config, &engine, "c.jpg", days);
    (place, config, engine, clock)
}

/// A round every hour, as the running program makes them; how many hours after `from` the item
/// went for good.
fn hours_until_gone(engine: &Engine, clock: &FakeClock, from: i64, most: i64) -> Option<i64> {
    (0..=most).find(|h| {
        clock.set(from + h * HOUR);
        engine.purge_due().unwrap().purged > 0
    })
}

#[test]
fn an_item_stays_when_the_clock_was_early_at_the_move() {
    // 365 days: due at once by the right clock. 420: it would be due 10 hours after it is put right.
    for early in [400 * DAY, 365 * DAY - 10 * HOUR] {
        let (_place, config, engine, clock) = binned_at(T0 - early, 365);
        let gone = hours_until_gone(&engine, &clock, T0, 24 * 9);
        assert_eq!(gone, Some(24 * 7), "hours after the clock was put right");
        // History told of it with a day that is true.
        let day = tidydrive::safe::date_words(T0 + 7 * DAY);
        let told = history_texts(&config);
        assert!(
            told.iter()
                .any(|t| t.contains(&format!("leave the Safe Bin for good from {day}"))),
            "{told:?}"
        );
    }
}

/// The clock ran 400 days ahead for a day and a half and is right again: nothing goes early, and
/// what is binned after it goes on its day, not a year later.
#[test]
fn an_item_stays_its_days_when_the_clock_was_ahead_for_a_while() {
    let (place, config, engine, clock) = binned_at(T0, 30);
    let ahead = T0 + DAY + 400 * DAY;
    assert_eq!(hours_until_gone(&engine, &clock, ahead, 36), None);
    let right = T0 + 3 * DAY;
    assert_eq!(hours_until_gone(&engine, &clock, right, 1), None);
    bin(&place, &config, &engine, "notes.txt", 30);
    let gone = hours_until_gone(&engine, &clock, right + HOUR, 24 * 40);
    assert_eq!(gone, Some(24 * 30));
}

/// Rounds that come as they should change nothing: what is due goes on its day.
#[test]
fn an_item_goes_on_its_day_when_the_clock_is_right() {
    let (_place, _config, engine, clock) = binned_at(T0, 30);
    assert_eq!(
        hours_until_gone(&engine, &clock, T0, 24 * 31),
        Some(24 * 30)
    );
}

/// The server runs `on` minutes and is off `off` minutes, again and again for a year, with a round
/// at each start and every hour; the day an item binned for 30 days went for good.
fn day_gone(on: i64, off: i64) -> Option<i64> {
    let (_place, _config, engine, clock) = binned_at(T0, 30);
    let mut start = 0;
    while start < 365 * 24 * 60 {
        for minute in (start..start + on).step_by(60) {
            clock.set(T0 + minute * 60);
            if engine.purge_due().unwrap().purged > 0 {
                return Some(minute / (24 * 60));
            }
        }
        start += on + off;
    }
    None
}

/// Each time off is a jump of more than 2 days; the wait after it once began again each time.
#[test]
fn an_item_goes_in_the_end_at_a_server_that_is_off_for_days_each_week() {
    let cases = [
        ("Monday 08 to Friday 18", 106, 62),
        ("22 hours of each 3 days", 22, 50),
        ("10 hours of each 3 days", 10, 62),
    ];
    for (words, on, off) in cases {
        let day = day_gone(on * 60, off * 60);
        assert!(
            day.is_some_and(|d| (30..60).contains(&d)),
            "{words}: {day:?}"
        );
    }
    let day = day_gone(30, 3 * 24 * 60 - 30);
    assert!(
        day.is_some_and(|d| (30..75).contains(&d)),
        "half an hour each 3 days: {day:?}"
    );
}

/// The clock runs far ahead for two hours in the middle of the wait: that is not its end.
#[test]
fn a_second_jump_does_not_end_the_wait() {
    let (_place, _config, engine, clock) = binned_at(T0 - 400 * DAY, 365);
    assert_eq!(hours_until_gone(&engine, &clock, T0, 24), None);
    let ahead = T0 + 900 * DAY;
    assert_eq!(hours_until_gone(&engine, &clock, ahead, 2), None);
    let gone = hours_until_gone(&engine, &clock, T0 + 27 * HOUR, 24 * 4);
    assert_eq!(gone, None, "hours after the clock was put right again");
}

/// The clock runs far ahead for two hours when an item was announced already: it is announced
/// again by the right clock and goes a week later, not at that far date.
#[test]
fn an_announced_item_goes_when_the_clock_was_ahead_for_two_hours() {
    let (_place, config, engine, clock) = binned_at(T0, 30);
    let before = 24 * 29 + 14;
    assert_eq!(hours_until_gone(&engine, &clock, T0, before), None);
    let ahead = T0 + 430 * DAY;
    assert_eq!(hours_until_gone(&engine, &clock, ahead, 1), None);
    let right = T0 + (before + 3) * HOUR;
    let gone = hours_until_gone(&engine, &clock, right, 24 * 60);
    assert!(
        gone.is_some_and(|h| (24 * 6..=24 * 7).contains(&h)),
        "{gone:?}"
    );
    // The last line of History that tells of it has a day that is true.
    let day = tidydrive::safe::date_words(right + 7 * DAY - HOUR);
    let told = history_texts(&config);
    let last = told.iter().rfind(|t| t.contains("for good from"));
    assert!(last.unwrap().contains(&day), "{day}: {told:?}");
}

/// The first round after days off comes while the Archive's disk is not there yet: the later day
/// is still told, in the first round that finds it.
#[test]
fn the_new_day_is_told_when_the_first_round_found_no_archive() {
    let (place, config, engine, clock) = binned_at(T0, 30);
    for h in 0..24 * 29 + 2 {
        clock.set(T0 + h * HOUR);
        engine.purge_due().unwrap();
    }
    let (root, disk) = (place.root(), place.dir.path().join("the-disk"));
    std::fs::rename(&root, &disk).unwrap();
    std::fs::create_dir(&root).unwrap();
    let on = T0 + 40 * DAY;
    clock.set(on);
    assert!(engine.purge_due().is_err());
    std::fs::remove_dir(&root).unwrap();
    std::fs::rename(&disk, &root).unwrap();
    let gone = hours_until_gone(&engine, &clock, on + HOUR, 24 * 20);
    assert_eq!(gone, Some(24 * 7));
    let told = history_texts(&config);
    let days = told.iter().filter(|t| t.contains("for good from"));
    assert_eq!(days.count(), 2, "{told:#?}");
}
