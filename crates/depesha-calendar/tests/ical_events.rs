//! The meetings of one CalDAV calendar object for a window: a repeat is expanded in the
//! meeting's own wall clock, without a time zone database.

#![cfg(test)]

use chrono::{DateTime, TimeZone, Utc};
use depesha_calendar::{Event, Mine, events_in};
use depesha_core::calendar::Party;

const HREF: &str = "/calendars/me/work/u1.ics";

fn utc(year: i32, month: u32, day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, 0, 0, 0)
        .single()
        .expect("a date")
}

/// A calendar object of these `VEVENT`s, each given by its lines, after the zone text `zone`.
fn object(zone: &str, events: &[&[&str]]) -> String {
    let mut text = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//Test//EN\r\n");
    text.push_str(zone);
    for lines in events {
        text.push_str("BEGIN:VEVENT\r\n");
        for line in *lines {
            text.push_str(line);
            text.push_str("\r\n");
        }
        text.push_str("END:VEVENT\r\n");
    }
    text.push_str("END:VCALENDAR\r\n");
    text
}

fn events(text: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Event> {
    events_in(text, "acc", HREF, &["Me@Example.org".to_owned()], from, to)
}

/// «20261102 10:00» for the start of each meeting.
fn starts(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|e| {
            let w = &e.start;
            format!("{:04}{:02}{:02} {:02}:{:02}", w.year, w.month, w.day, w.hour, w.minute)
        })
        .collect()
}

fn days(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|e| format!("{:04}{:02}{:02}", e.start.year, e.start.month, e.start.day))
        .collect()
}

fn ids(events: &[Event]) -> Vec<&str> {
    events.iter().map(|e| e.id.as_str()).collect()
}

/// The zone of the examples of RFC 5545, with the rules of 1997.
const NEW_YORK: &str = "BEGIN:VTIMEZONE\r\nTZID:America/New_York\r\nBEGIN:STANDARD\r\n\
    DTSTART:19671029T020000\r\nRRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\r\nTZOFFSETFROM:-0400\r\n\
    TZOFFSETTO:-0500\r\nTZNAME:EST\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:19870405T020000\r\n\
    RRULE:FREQ=YEARLY;BYDAY=1SU;BYMONTH=4\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nTZNAME:EDT\r\n\
    END:DAYLIGHT\r\nEND:VTIMEZONE\r\n";

/// The zone as Exchange writes it: a Windows name and no daylight saving.
const MOSCOW: &str = "BEGIN:VTIMEZONE\r\nTZID:Russian Standard Time\r\nBEGIN:STANDARD\r\n\
    DTSTART:16010101T000000\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0300\r\nEND:STANDARD\r\n\
    BEGIN:DAYLIGHT\r\nDTSTART:16010101T000000\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0300\r\n\
    END:DAYLIGHT\r\nEND:VTIMEZONE\r\n";

const BERLIN: &str = "BEGIN:VTIMEZONE\r\nTZID:Europe/Berlin\r\nBEGIN:DAYLIGHT\r\nTZOFFSETFROM:+0100\r\n\
    TZOFFSETTO:+0200\r\nTZNAME:CEST\r\nDTSTART:19700329T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\n\
    END:DAYLIGHT\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nTZNAME:CET\r\n\
    DTSTART:19701025T030000\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";

const WINDOWS_BERLIN: &str = "BEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\nBEGIN:STANDARD\r\n\
    DTSTART:16010101T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\n\
    RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\n\
    DTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
    RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";

/// The days an example of RFC 5545 §3.8.5.3 falls on: 09:00 New York time from `start`, before
/// the year `before`.
fn rfc(start: &str, rule: &str, extra: &[&str], before: i32) -> Vec<String> {
    let dtstart = format!("DTSTART;TZID=America/New_York:{start}T090000");
    let rrule = format!("RRULE:{rule}");
    let mut lines = vec!["UID:rfc", "SUMMARY:Example", dtstart.as_str(), rrule.as_str()];
    lines.extend(extra);
    let found = events(&object(NEW_YORK, &[&lines]), utc(1990, 1, 1), utc(before, 1, 1));
    assert!(
        found.iter().all(|e| (e.start.hour, e.start.minute) == (9, 0)),
        "{rule}: {:?}",
        starts(&found)
    );
    days(&found)
}

#[test]
fn the_daily_examples_of_rfc_5545() {
    assert_eq!(
        rfc("19970902", "FREQ=DAILY;COUNT=10", &[], 2000),
        [
            "19970902", "19970903", "19970904", "19970905", "19970906", "19970907", "19970908", "19970909", "19970910",
            "19970911"
        ]
    );
    let until = rfc("19970902", "FREQ=DAILY;UNTIL=19971224T000000Z", &[], 2000);
    assert_eq!(until.len(), 113);
    assert_eq!(until.first().map(String::as_str), Some("19970902"));
    assert_eq!(until.last().map(String::as_str), Some("19971223"));
    assert_eq!(
        rfc("19970902", "FREQ=DAILY;INTERVAL=2", &[], 2000).get(..3),
        Some(&["19970902", "19970904", "19970906"].map(String::from)[..])
    );
    assert_eq!(
        rfc("19970902", "FREQ=DAILY;INTERVAL=10;COUNT=5", &[], 2000),
        ["19970902", "19970912", "19970922", "19971002", "19971012"]
    );
    // Every day in January, for three years: by a yearly rule and by a daily one.
    for rule in [
        "FREQ=YEARLY;UNTIL=20000131T140000Z;BYMONTH=1;BYDAY=SU,MO,TU,WE,TH,FR,SA",
        "FREQ=DAILY;UNTIL=20000131T140000Z;BYMONTH=1",
    ] {
        let january = rfc("19980101", rule, &[], 2001);
        assert_eq!(january.len(), 93, "{rule}");
        assert!(january.iter().all(|day| day.get(4..6) == Some("01")), "{rule}");
        assert_eq!(january.last().map(String::as_str), Some("20000131"), "{rule}");
    }
}

#[test]
fn the_weekly_examples_of_rfc_5545() {
    assert_eq!(
        rfc("19970902", "FREQ=WEEKLY;COUNT=10", &[], 2000),
        [
            "19970902", "19970909", "19970916", "19970923", "19970930", "19971007", "19971014", "19971021", "19971028",
            "19971104"
        ]
    );
    let tuesdays_and_thursdays = [
        "19970902", "19970904", "19970909", "19970911", "19970916", "19970918", "19970923", "19970925", "19970930",
        "19971002",
    ];
    assert_eq!(
        rfc(
            "19970902",
            "FREQ=WEEKLY;UNTIL=19971007T000000Z;WKST=SU;BYDAY=TU,TH",
            &[],
            2000
        ),
        tuesdays_and_thursdays
    );
    assert_eq!(
        rfc("19970902", "FREQ=WEEKLY;COUNT=10;WKST=SU;BYDAY=TU,TH", &[], 2000),
        tuesdays_and_thursdays
    );
    assert_eq!(
        rfc(
            "19970901",
            "FREQ=WEEKLY;INTERVAL=2;UNTIL=19971224T000000Z;WKST=SU;BYDAY=MO,WE,FR",
            &[],
            2000
        ),
        [
            "19970901", "19970903", "19970905", "19970915", "19970917", "19970919", "19970929", "19971001", "19971003",
            "19971013", "19971015", "19971017", "19971027", "19971029", "19971031", "19971110", "19971112", "19971114",
            "19971124", "19971126", "19971128", "19971208", "19971210", "19971212", "19971222"
        ]
    );
    assert_eq!(
        rfc(
            "19970902",
            "FREQ=WEEKLY;INTERVAL=2;COUNT=8;WKST=SU;BYDAY=TU,TH",
            &[],
            2000
        ),
        [
            "19970902", "19970904", "19970916", "19970918", "19970930", "19971002", "19971014", "19971016"
        ]
    );
    // The day a week starts on decides which weeks are every other one.
    assert_eq!(
        rfc(
            "19970805",
            "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO",
            &[],
            2000
        ),
        ["19970805", "19970810", "19970819", "19970824"]
    );
    assert_eq!(
        rfc(
            "19970805",
            "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
            &[],
            2000
        ),
        ["19970805", "19970817", "19970819", "19970831"]
    );
}

#[test]
fn the_monthly_examples_of_rfc_5545() {
    assert_eq!(
        rfc("19970905", "FREQ=MONTHLY;COUNT=10;BYDAY=1FR", &[], 2000),
        [
            "19970905", "19971003", "19971107", "19971205", "19980102", "19980206", "19980306", "19980403", "19980501",
            "19980605"
        ]
    );
    assert_eq!(
        rfc("19970907", "FREQ=MONTHLY;INTERVAL=2;COUNT=10;BYDAY=1SU,-1SU", &[], 2000),
        [
            "19970907", "19970928", "19971102", "19971130", "19980104", "19980125", "19980301", "19980329", "19980503",
            "19980531"
        ]
    );
    assert_eq!(
        rfc("19970922", "FREQ=MONTHLY;COUNT=6;BYDAY=-2MO", &[], 2000),
        ["19970922", "19971020", "19971117", "19971222", "19980119", "19980216"]
    );
    assert_eq!(
        rfc("19970928", "FREQ=MONTHLY;BYMONTHDAY=-3", &[], 2000).get(..6),
        Some(&["19970928", "19971029", "19971128", "19971229", "19980129", "19980226"].map(String::from)[..])
    );
    assert_eq!(
        rfc("19970902", "FREQ=MONTHLY;COUNT=10;BYMONTHDAY=2,15", &[], 2000),
        [
            "19970902", "19970915", "19971002", "19971015", "19971102", "19971115", "19971202", "19971215", "19980102",
            "19980115"
        ]
    );
    assert_eq!(
        rfc("19970930", "FREQ=MONTHLY;COUNT=10;BYMONTHDAY=1,-1", &[], 2000),
        [
            "19970930", "19971001", "19971031", "19971101", "19971130", "19971201", "19971231", "19980101", "19980131",
            "19980201"
        ]
    );
    assert_eq!(
        rfc(
            "19970910",
            "FREQ=MONTHLY;INTERVAL=18;COUNT=10;BYMONTHDAY=10,11,12,13,14,15",
            &[],
            2000
        ),
        [
            "19970910", "19970911", "19970912", "19970913", "19970914", "19970915", "19990310", "19990311", "19990312",
            "19990313"
        ]
    );
    assert_eq!(
        rfc("19970902", "FREQ=MONTHLY;INTERVAL=2;BYDAY=TU", &[], 1998),
        [
            "19970902", "19970909", "19970916", "19970923", "19970930", "19971104", "19971111", "19971118", "19971125"
        ]
    );
    // Friday the 13th: the start is no such day, and the file leaves it out itself.
    assert_eq!(
        rfc(
            "19970902",
            "FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13",
            &["EXDATE;TZID=America/New_York:19970902T090000"],
            2001
        ),
        ["19980213", "19980313", "19981113", "19990813", "20001013"]
    );
    assert_eq!(
        rfc(
            "19970913",
            "FREQ=MONTHLY;BYDAY=SA;BYMONTHDAY=7,8,9,10,11,12,13",
            &[],
            1999
        )
        .get(..10),
        Some(
            &[
                "19970913", "19971011", "19971108", "19971213", "19980110", "19980207", "19980307", "19980411",
                "19980509", "19980613"
            ]
            .map(String::from)[..]
        )
    );
    // A day the month does not have is no occurrence, and is not counted.
    assert_eq!(
        rfc("20070115", "FREQ=MONTHLY;BYMONTHDAY=15,30;COUNT=5", &[], 2010),
        ["20070115", "20070130", "20070215", "20070315", "20070330"]
    );
}

#[test]
fn the_yearly_examples_of_rfc_5545() {
    assert_eq!(
        rfc("19970610", "FREQ=YEARLY;COUNT=10;BYMONTH=6,7", &[], 2010),
        [
            "19970610", "19970710", "19980610", "19980710", "19990610", "19990710", "20000610", "20000710", "20010610",
            "20010710"
        ]
    );
    assert_eq!(
        rfc("19970310", "FREQ=YEARLY;INTERVAL=2;COUNT=10;BYMONTH=1,2,3", &[], 2010),
        [
            "19970310", "19990110", "19990210", "19990310", "20010110", "20010210", "20010310", "20030110", "20030210",
            "20030310"
        ]
    );
    assert_eq!(
        rfc("19970519", "FREQ=YEARLY;BYDAY=20MO", &[], 2000),
        ["19970519", "19980518", "19990517"]
    );
    // With no month named, the ordinal counts within the year: its last Monday.
    assert_eq!(
        rfc("19971229", "FREQ=YEARLY;BYDAY=-1MO", &[], 2000),
        ["19971229", "19981228", "19991227"]
    );
    assert_eq!(
        rfc("19970313", "FREQ=YEARLY;BYMONTH=3;BYDAY=TH", &[], 2000),
        [
            "19970313", "19970320", "19970327", "19980305", "19980312", "19980319", "19980326", "19990304", "19990311",
            "19990318", "19990325"
        ]
    );
    assert_eq!(
        rfc("19970605", "FREQ=YEARLY;BYDAY=TH;BYMONTH=6,7,8", &[], 1998),
        [
            "19970605", "19970612", "19970619", "19970626", "19970703", "19970710", "19970717", "19970724", "19970731",
            "19970807", "19970814", "19970821", "19970828"
        ]
    );
    assert_eq!(
        rfc(
            "19961105",
            "FREQ=YEARLY;INTERVAL=4;BYMONTH=11;BYDAY=TU;BYMONTHDAY=2,3,4,5,6,7,8",
            &[],
            2005
        ),
        ["19961105", "20001107", "20041102"]
    );
}

#[test]
fn a_meeting_on_three_days_a_week_stops_at_its_count() {
    let text = object(
        MOSCOW,
        &[&[
            "UID:u1",
            "SUMMARY:Планёрка",
            "LOCATION:Переговорная 4",
            "ORGANIZER;CN=Марина:mailto:marina@example.org",
            "DTSTART;TZID=Russian Standard Time:20261102T100000",
            "DURATION:PT1H30M",
            "RRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=7",
        ]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 12, 1));
    assert_eq!(
        starts(&found),
        [
            "20261102 10:00",
            "20261104 10:00",
            "20261106 10:00",
            "20261109 10:00",
            "20261111 10:00",
            "20261113 10:00",
            "20261116 10:00"
        ]
    );
    assert_eq!(ids(&found)[0], format!("{HREF}#20261102T100000"));
    assert_eq!(ids(&found)[6], format!("{HREF}#20261116T100000"));
    for e in &found {
        assert_eq!(e.account_id, "acc");
        assert_eq!(e.change_key, None);
        assert_eq!(e.uid.as_deref(), Some("u1"));
        assert_eq!(e.title, "Планёрка");
        assert_eq!(e.location.as_deref(), Some("Переговорная 4"));
        assert_eq!(e.start.zone.as_deref(), Some("Europe/Moscow"));
        assert_eq!(e.start.offset, Some(3 * 3600));
        assert_eq!((e.end.day, e.end.hour, e.end.minute), (e.start.day, 11, 30));
        assert_eq!(e.end.offset, Some(3 * 3600));
        assert!(!e.all_day && !e.cancelled);
    }
}

#[test]
fn the_last_friday_of_each_month() {
    let text = object(
        MOSCOW,
        &[&[
            "UID:u1",
            "DTSTART;TZID=Russian Standard Time:20260130T160000",
            "RRULE:FREQ=MONTHLY;BYDAY=-1FR",
        ]],
    );
    assert_eq!(
        days(&events(&text, utc(2026, 1, 1), utc(2026, 7, 1))),
        ["20260130", "20260227", "20260327", "20260424", "20260529", "20260626"]
    );
}

#[test]
fn a_yearly_meeting_on_the_fourth_thursday_of_november() {
    let text = object(
        MOSCOW,
        &[&[
            "UID:u1",
            "DTSTART;TZID=Russian Standard Time:20261126T120000",
            "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=4TH",
        ]],
    );
    assert_eq!(
        days(&events(&text, utc(2026, 1, 1), utc(2029, 1, 1))),
        ["20261126", "20271125", "20281123"]
    );
}

#[test]
fn until_in_utc_is_an_instant_and_without_z_the_meeting_s_own_clock() {
    let last = |until: &str| {
        let rule = format!("RRULE:FREQ=DAILY;UNTIL={until}");
        let text = object(
            MOSCOW,
            &[&[
                "UID:u1",
                "DTSTART;TZID=Russian Standard Time:20261101T090000",
                rule.as_str(),
            ]],
        );
        days(&events(&text, utc(2026, 10, 1), utc(2026, 12, 1)))
            .last()
            .cloned()
            .unwrap_or_default()
    };
    // 09:00 in Moscow is 06:00 UTC.
    assert_eq!(last("20261105T060000Z"), "20261105");
    assert_eq!(last("20261105T055959Z"), "20261104");
    assert_eq!(last("20261105T090000"), "20261105");
    assert_eq!(last("20261105T085959"), "20261104");
    assert_eq!(last("20261105"), "20261105");
}

#[test]
fn an_excluded_occurrence_is_not_shown() {
    let text = object(
        BERLIN,
        &[&[
            "UID:u1",
            "DTSTART;TZID=Europe/Berlin:20261102T090000",
            "DTEND;TZID=Europe/Berlin:20261102T100000",
            "RRULE:FREQ=WEEKLY",
            "EXDATE;TZID=Europe/Berlin:20261109T090000,20261116T090000",
            // 09:00 in Berlin in November, written in UTC.
            "EXDATE:20261123T080000Z",
        ]],
    );
    assert_eq!(
        days(&events(&text, utc(2026, 11, 1), utc(2026, 12, 1))),
        ["20261102", "20261130"]
    );
}

/// A weekly meeting at 10:00 Moscow time on Mondays, with its occurrences of `overrides`.
fn moved(overrides: &[&[&str]]) -> String {
    let master: &[&str] = &[
        "UID:u1",
        "SUMMARY:Планёрка",
        "DTSTART;TZID=Russian Standard Time:20261102T100000",
        "DTEND;TZID=Russian Standard Time:20261102T110000",
        "RRULE:FREQ=WEEKLY",
    ];
    let mut all = vec![master];
    all.extend(overrides);
    object(MOSCOW, &all)
}

#[test]
fn a_moved_occurrence_shows_at_its_new_time_in_and_out_of_the_window() {
    let text = moved(&[
        // From the Monday after the window into its Thursday.
        &[
            "UID:u1",
            "SUMMARY:Планёрка (перенос)",
            "RECURRENCE-ID;TZID=Russian Standard Time:20261116T100000",
            "DTSTART;TZID=Russian Standard Time:20261112T150000",
            "DTEND;TZID=Russian Standard Time:20261112T160000",
        ],
        // From the window's own Monday to a day after it.
        &[
            "UID:u1",
            "SUMMARY:Планёрка",
            "RECURRENCE-ID;TZID=Russian Standard Time:20261109T100000",
            "DTSTART;TZID=Russian Standard Time:20261120T100000",
            "DTEND;TZID=Russian Standard Time:20261120T110000",
        ],
    ]);
    let week = events(&text, utc(2026, 11, 9), utc(2026, 11, 16));
    assert_eq!(starts(&week), ["20261112 15:00"]);
    assert_eq!(ids(&week), [format!("{HREF}#20261116T100000")]);
    assert_eq!(week[0].title, "Планёрка (перенос)");
    assert_eq!((week[0].end.hour, week[0].end.offset), (16, Some(3 * 3600)));

    let next = events(&text, utc(2026, 11, 16), utc(2026, 11, 23));
    assert_eq!(starts(&next), ["20261120 10:00"]);
    assert_eq!(ids(&next), [format!("{HREF}#20261109T100000")]);
}

#[test]
fn a_meeting_keeps_its_sequence_and_one_without_has_none() {
    let text = object(
        "",
        &[
            &[
                "UID:u1",
                "SEQUENCE:3",
                "DTSTART:20261102T100000Z",
                "DTEND:20261102T110000Z",
            ],
            &["UID:u2", "DTSTART:20261103T100000Z", "DTEND:20261103T110000Z"],
        ],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 5));
    let versions: Vec<(Option<&str>, Option<u32>)> = found.iter().map(|e| (e.uid.as_deref(), e.sequence)).collect();
    assert_eq!(versions, [(Some("u1"), Some(3)), (Some("u2"), None)]);
}

/// Google numbers a moved occurrence on its own, while a letter that cancels the repeat carries the
/// repeat's version.
#[test]
fn a_moved_occurrence_carries_the_version_of_its_repeat_and_one_alone_its_own() {
    let text = object(
        MOSCOW,
        &[
            &[
                "UID:u1",
                "SEQUENCE:1",
                "DTSTART;TZID=Russian Standard Time:20261102T100000",
                "DTEND;TZID=Russian Standard Time:20261102T110000",
                "RRULE:FREQ=WEEKLY;COUNT=2",
            ],
            &[
                "UID:u1",
                "SEQUENCE:3",
                "RECURRENCE-ID;TZID=Russian Standard Time:20261109T100000",
                "DTSTART;TZID=Russian Standard Time:20261110T100000",
                "DTEND;TZID=Russian Standard Time:20261110T110000",
            ],
            &[
                "UID:u2",
                "SEQUENCE:3",
                "RECURRENCE-ID;TZID=Russian Standard Time:20261111T100000",
                "DTSTART;TZID=Russian Standard Time:20261112T100000",
                "DTEND;TZID=Russian Standard Time:20261112T110000",
            ],
        ],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 20));
    let versions: Vec<(String, Option<u32>)> = starts(&found)
        .into_iter()
        .zip(found.iter().map(|e| e.sequence))
        .collect();
    assert_eq!(
        versions,
        [
            ("20261102 10:00".to_owned(), Some(1)),
            ("20261110 10:00".to_owned(), Some(1)),
            ("20261112 10:00".to_owned(), Some(3))
        ]
    );
}

#[test]
fn a_cancelled_occurrence_stays_and_says_it_is_cancelled() {
    let text = moved(&[&[
        "UID:u1",
        "SUMMARY:Планёрка",
        // The same Monday at 10:00 Moscow time, written in UTC.
        "RECURRENCE-ID:20261109T070000Z",
        "DTSTART;TZID=Russian Standard Time:20261109T100000",
        "DTEND;TZID=Russian Standard Time:20261109T110000",
        "STATUS:CANCELLED",
    ]]);
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 17));
    assert_eq!(days(&found), ["20261102", "20261109", "20261116"]);
    let cancelled: Vec<bool> = found.iter().map(|e| e.cancelled).collect();
    assert_eq!(cancelled, [false, true, false]);
    assert_eq!(found[1].id, format!("{HREF}#20261109T100000"));
}

#[test]
fn a_whole_day_repeat_keeps_its_dates() {
    let text = object(
        "",
        &[&[
            "UID:u1",
            "SUMMARY:Дежурство",
            "DTSTART;VALUE=DATE:20261102",
            "RRULE:FREQ=WEEKLY;COUNT=3",
        ]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 12, 1));
    assert_eq!(days(&found), ["20261102", "20261109", "20261116"]);
    assert_eq!(ids(&found)[1], format!("{HREF}#20261109"));
    for e in &found {
        assert!(e.all_day && e.start.all_day && e.end.all_day);
        assert_eq!((e.start.zone.as_deref(), e.start.offset), (None, None));
        // No end: the one day; the end is the day after, not part of the meeting.
        assert_eq!(e.end.day, e.start.day + 1);
    }

    let two_days = object(
        "",
        &[&[
            "UID:u1",
            "DTSTART;VALUE=DATE:20261102",
            "DTEND;VALUE=DATE:20261104",
            "RRULE:FREQ=MONTHLY;COUNT=2",
        ]],
    );
    let found = events(&two_days, utc(2026, 11, 1), utc(2027, 1, 1));
    let spans: Vec<_> = found
        .iter()
        .map(|e| (e.start.month, e.start.day, e.end.month, e.end.day))
        .collect();
    assert_eq!(spans, [(11, 2, 11, 4), (12, 2, 12, 4)]);
}

#[test]
fn daylight_saving_moves_the_offset_and_keeps_the_wall_clock() {
    let text = object(
        BERLIN,
        &[&[
            "UID:u1",
            "DTSTART;TZID=Europe/Berlin:20260316T090000",
            "DTEND;TZID=Europe/Berlin:20260316T093000",
            "RRULE:FREQ=WEEKLY",
        ]],
    );
    let walls = |from, to| {
        events(&text, from, to)
            .iter()
            .map(|e| (e.start.month, e.start.day, e.start.hour, e.start.offset, e.end.offset))
            .collect::<Vec<_>>()
    };
    let (winter, summer) = (Some(3600), Some(2 * 3600));
    assert_eq!(
        walls(utc(2026, 3, 1), utc(2026, 4, 14)),
        [
            (3, 16, 9, winter, winter),
            (3, 23, 9, winter, winter),
            (3, 30, 9, summer, summer),
            (4, 6, 9, summer, summer),
            (4, 13, 9, summer, summer)
        ]
    );
    assert_eq!(
        walls(utc(2026, 10, 19), utc(2026, 11, 1)),
        [(10, 19, 9, summer, summer), (10, 26, 9, winter, winter)]
    );
}

#[test]
fn a_windows_zone_name_is_its_iana_zone() {
    let berlin = object(
        WINDOWS_BERLIN,
        &[&[
            "UID:u1",
            "DTSTART;TZID=W. Europe Standard Time:20260323T090000",
            "RRULE:FREQ=WEEKLY;COUNT=2",
        ]],
    );
    let found = events(&berlin, utc(2026, 3, 1), utc(2026, 5, 1));
    let zones: Vec<_> = found
        .iter()
        .map(|e| (e.start.day, e.start.hour, e.start.zone.as_deref(), e.start.offset))
        .collect();
    assert_eq!(
        zones,
        [
            (23, 9, Some("Europe/Berlin"), Some(3600)),
            (30, 9, Some("Europe/Berlin"), Some(2 * 3600))
        ]
    );
}

#[test]
fn a_rule_with_a_part_not_supported_shows_its_first_occurrence_only() {
    for rule in [
        "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
        "FREQ=YEARLY;BYWEEKNO=48",
        "FREQ=YEARLY;BYYEARDAY=334",
        "FREQ=DAILY;BYHOUR=9,17",
        "FREQ=DAILY;BYMINUTE=0,30",
        "FREQ=DAILY;BYSECOND=0",
        "FREQ=HOURLY",
        "FREQ=MINUTELY;INTERVAL=30",
        "FREQ=SECONDLY",
        "INTERVAL=2",
        "FREQ=DAILY;INTERVAL=often",
    ] {
        let rrule = format!("RRULE:{rule}");
        let text = object(
            MOSCOW,
            &[&[
                "UID:u1",
                "DTSTART;TZID=Russian Standard Time:20261130T090000",
                rrule.as_str(),
            ]],
        );
        let found = events(&text, utc(2026, 11, 1), utc(2027, 3, 1));
        assert_eq!(starts(&found), ["20261130 09:00"], "{rule}");
        assert_eq!(ids(&found), [format!("{HREF}#20261130T090000")], "{rule}");
    }
}

#[test]
fn a_rule_counted_from_far_back_stops_at_the_guard() {
    // Counting 20 000 days from 1990 walks one day at a time; the guard stops it in 2017.
    let text = object(
        MOSCOW,
        &[&[
            "UID:u1",
            "DTSTART;TZID=Russian Standard Time:19900101T090000",
            "RRULE:FREQ=DAILY;COUNT=20000",
        ]],
    );
    assert_eq!(
        days(&events(&text, utc(1990, 1, 1), utc(1990, 1, 4))),
        ["19900101", "19900102", "19900103"]
    );
    assert_eq!(
        days(&events(&text, utc(2026, 11, 1), utc(2026, 11, 8))),
        Vec::<String>::new()
    );

    // A rule no day matches is counted to no end of its own.
    let never = object(
        MOSCOW,
        &[&[
            "UID:u1",
            "DTSTART;TZID=Russian Standard Time:20000101T090000",
            "RRULE:FREQ=DAILY;BYMONTH=2;BYMONTHDAY=30;COUNT=3",
        ]],
    );
    assert_eq!(days(&events(&never, utc(1999, 1, 1), utc(9999, 1, 1))), ["20000101"]);
}

#[test]
fn a_window_far_into_an_endless_repeat_is_reached_without_walking_from_the_start() {
    let since_1990 = |start: &str, rule: &str, from, to| {
        let dtstart = format!("DTSTART;TZID=Russian Standard Time:{start}T090000");
        let rrule = format!("RRULE:{rule}");
        let text = object(MOSCOW, &[&["UID:u1", dtstart.as_str(), rrule.as_str()]]);
        days(&events(&text, from, to))
    };
    // More than 13 000 days after the start: past the guard if counted one by one.
    assert_eq!(
        since_1990("19900101", "FREQ=DAILY", utc(2026, 11, 1), utc(2026, 11, 4)),
        ["20261101", "20261102", "20261103"]
    );
    assert_eq!(
        since_1990("19900101", "FREQ=WEEKLY;INTERVAL=2", utc(2026, 11, 1), utc(2026, 12, 1)),
        ["20261102", "20261116", "20261130"]
    );
    assert_eq!(
        since_1990("19900115", "FREQ=MONTHLY;INTERVAL=5", utc(2026, 1, 1), utc(2027, 1, 1)),
        ["20260415", "20260915"]
    );
    assert_eq!(
        since_1990("19920229", "FREQ=YEARLY;INTERVAL=4", utc(2026, 1, 1), utc(2033, 1, 1)),
        ["20280229", "20320229"]
    );
}

#[test]
fn my_part_in_a_meeting_is_my_answer_or_that_i_hold_it() {
    let mine = |lines: &[&str]| {
        let mut all = vec!["UID:u1", "DTSTART:20261102T090000Z"];
        all.extend(lines);
        let found = events(&object("", &[&all]), utc(2026, 11, 1), utc(2026, 11, 3));
        found.first().map(|e| e.mine)
    };
    let boss = "ORGANIZER;CN=Boss:mailto:boss@example.org";
    assert_eq!(mine(&["ORGANIZER:mailto:me@example.org"]), Some(Mine::Organizer));
    // An event of one's own calendar, with nobody invited.
    assert_eq!(mine(&[]), Some(Mine::Organizer));
    for (answer, part) in [
        ("ACCEPTED", Mine::Accepted),
        ("TENTATIVE", Mine::Tentative),
        ("DECLINED", Mine::Declined),
        ("NEEDS-ACTION", Mine::Unanswered),
    ] {
        let me = format!("ATTENDEE;PARTSTAT={answer}:mailto:ME@example.ORG");
        assert_eq!(mine(&[boss, me.as_str()]), Some(part), "{answer}");
    }
    assert_eq!(mine(&[boss, "ATTENDEE:mailto:me@example.org"]), Some(Mine::Unanswered));
    assert_eq!(
        mine(&[boss, "ATTENDEE;PARTSTAT=ACCEPTED:mailto:other@example.org"]),
        Some(Mine::Unknown)
    );

    // One occurrence declined, the repeat accepted.
    let text = moved(&[&[
        "UID:u1",
        "RECURRENCE-ID;TZID=Russian Standard Time:20261109T100000",
        "DTSTART;TZID=Russian Standard Time:20261109T100000",
        "ORGANIZER:mailto:boss@example.org",
        "ATTENDEE;PARTSTAT=DECLINED:mailto:me@example.org",
    ]]);
    let text = text.replacen(
        "RRULE:FREQ=WEEKLY\r\n",
        "RRULE:FREQ=WEEKLY\r\nORGANIZER:mailto:boss@example.org\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:me@example.org\r\n",
        1,
    );
    let parts: Vec<_> = events(&text, utc(2026, 11, 1), utc(2026, 11, 17))
        .iter()
        .map(|e| e.mine)
        .collect();
    assert_eq!(parts, [Mine::Accepted, Mine::Declined, Mine::Accepted]);
}

#[test]
fn a_single_meeting_is_the_object_itself() {
    let text = object(
        BERLIN,
        &[&[
            "UID:u1",
            "SUMMARY:Обед",
            "ORGANIZER;CN=Boss:mailto:boss@example.org",
            "DTSTART;TZID=Europe/Berlin:20261103T130000",
            "DTEND;TZID=Europe/Berlin:20261103T140000",
        ]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 8));
    let [one] = found.as_slice() else {
        panic!("one meeting expected, got {found:?}");
    };
    assert_eq!(one.id, HREF);
    assert_eq!(one.change_key, None);
    assert_eq!(one.uid.as_deref(), Some("u1"));
    assert_eq!(one.title, "Обед");
    assert_eq!(
        one.organizer,
        Some(Party {
            name: "Boss".into(),
            email: "boss@example.org".into()
        })
    );
    assert_eq!((one.start.hour, one.end.hour, one.start.offset), (13, 14, Some(3600)));
    assert!(events(&text, utc(2026, 11, 4), utc(2026, 11, 8)).is_empty());
}

#[test]
fn an_occurrence_of_a_repeat_in_utc_is_named_in_utc() {
    let text = object(
        "",
        &[&["UID:u1", "DTSTART:20261102T090000Z", "RRULE:FREQ=WEEKLY;COUNT=2"]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 12, 1));
    assert_eq!(
        ids(&found),
        [format!("{HREF}#20261102T090000Z"), format!("{HREF}#20261109T090000Z")]
    );
    assert!(found.iter().all(|e| e.start.offset == Some(0)));
}

#[test]
fn a_moved_occurrence_without_its_repeat_shows_on_its_own() {
    // An invitation to one occurrence only: the server holds no repeat for it.
    let text = object(
        MOSCOW,
        &[&[
            "UID:u1",
            "RECURRENCE-ID;TZID=Russian Standard Time:20261109T100000",
            "DTSTART;TZID=Russian Standard Time:20261110T100000",
        ]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 12, 1));
    assert_eq!(starts(&found), ["20261110 10:00"]);
    assert_eq!(ids(&found), [format!("{HREF}#20261109T100000")]);
}

#[test]
fn a_floating_time_is_kept_wherever_the_reader_may_be() {
    // No zone: 09:00 of the reader's own clock, which may be from UTC-12 to UTC+14.
    let text = object(
        "",
        &[&[
            "UID:u1",
            "DTSTART:20261101T090000",
            "DTEND:20261101T100000",
            "RRULE:FREQ=DAILY",
        ]],
    );
    let found = events(&text, utc(2026, 11, 2), utc(2026, 11, 3));
    assert_eq!(days(&found), ["20261102", "20261103"]);
    assert!(found.iter().all(|e| e.start.zone.is_none() && e.start.offset.is_none()));
}

#[test]
fn a_reminder_of_the_meeting_lends_it_neither_an_attendee_nor_a_length() {
    // Google writes the owner's own meeting without an organizer, and an email reminder to the
    // owner's address.
    let text = object(
        "",
        &[&[
            "UID:u1",
            "SUMMARY:Своё",
            "DTSTART:20261102T090000Z",
            "BEGIN:VALARM",
            "ACTION:EMAIL",
            "TRIGGER:-PT30M",
            "SUMMARY:Напоминание",
            "DESCRIPTION:Напоминание",
            "ATTENDEE:mailto:me@example.org",
            "DURATION:PT15M",
            "REPEAT:1",
            "END:VALARM",
        ]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 3));
    let [one] = found.as_slice() else {
        panic!("one meeting expected, got {found:?}");
    };
    assert_eq!(one.mine, Mine::Organizer);
    assert_eq!(one.title, "Своё");
    // No `DTEND` and no `DURATION` of its own: the meeting has no length.
    assert_eq!((one.end.hour, one.end.minute), (9, 0));
}

#[test]
fn the_days_rdate_lists_join_the_repeat_beyond_its_count_and_until() {
    let master = |rule: &str| {
        let rule = format!("RRULE:{rule}");
        let text = object(
            MOSCOW,
            &[&[
                "UID:u1",
                "DTSTART;TZID=Russian Standard Time:20261102T100000",
                "DTEND;TZID=Russian Standard Time:20261102T110000",
                rule.as_str(),
                // A day of the rule listed again is one occurrence.
                "RDATE;TZID=Russian Standard Time:20261104T100000,20261118T150000,20261109T100000",
                "RDATE:20261125T070000Z",
                "RDATE;TZID=Russian Standard Time:20261120T100000",
                "EXDATE;TZID=Russian Standard Time:20261120T100000",
            ]],
        );
        events(&text, utc(2026, 11, 1), utc(2026, 12, 1))
    };
    let found = master("FREQ=WEEKLY;COUNT=2");
    assert_eq!(
        starts(&found),
        [
            "20261102 10:00",
            "20261104 10:00",
            "20261109 10:00",
            "20261118 15:00",
            "20261125 10:00"
        ]
    );
    assert_eq!(ids(&found)[3], format!("{HREF}#20261118T150000"));
    assert_eq!(ids(&found)[4], format!("{HREF}#20261125T100000"));
    assert_eq!((found[3].end.hour, found[3].start.offset), (16, Some(3 * 3600)));
    assert_eq!(
        days(&master("FREQ=WEEKLY;UNTIL=20261110T000000Z")),
        ["20261102", "20261104", "20261109", "20261118", "20261125"]
    );

    // Days alone, with no rule, make a repeat as well.
    let dates = object(
        "",
        &[&[
            "UID:u1",
            "DTSTART;VALUE=DATE:20261102",
            "RDATE;VALUE=DATE:20261105,20261107",
        ]],
    );
    let found = events(&dates, utc(2026, 11, 1), utc(2026, 12, 1));
    assert_eq!(days(&found), ["20261102", "20261105", "20261107"]);
    assert_eq!(ids(&found)[1], format!("{HREF}#20261105"));
    assert!(found.iter().all(|e| e.all_day && e.end.day == e.start.day + 1));
}

#[test]
fn a_single_meeting_replaced_by_its_moved_occurrence_shows_once() {
    let text = object(
        BERLIN,
        &[
            &[
                "UID:u1",
                "SUMMARY:Обед",
                "DTSTART;TZID=Europe/Berlin:20261103T130000",
                "DTEND;TZID=Europe/Berlin:20261103T140000",
            ],
            &[
                "UID:u1",
                "SUMMARY:Обед",
                "RECURRENCE-ID;TZID=Europe/Berlin:20261103T130000",
                "DTSTART;TZID=Europe/Berlin:20261103T150000",
                "DTEND;TZID=Europe/Berlin:20261103T160000",
            ],
        ],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 8));
    assert_eq!(starts(&found), ["20261103 15:00"]);
    assert_eq!(ids(&found), [format!("{HREF}#20261103T130000")]);
}

#[test]
fn count_counts_the_occurrences_an_exdate_then_removes() {
    let text = object(
        MOSCOW,
        &[&[
            "UID:u1",
            "DTSTART;TZID=Russian Standard Time:20261102T100000",
            "RRULE:FREQ=DAILY;COUNT=5",
            "EXDATE;TZID=Russian Standard Time:20261104T100000",
        ]],
    );
    assert_eq!(
        days(&events(&text, utc(2026, 11, 1), utc(2026, 12, 1))),
        ["20261102", "20261103", "20261105", "20261106"]
    );
}

#[test]
fn the_length_is_dtend_before_duration_and_never_runs_backwards() {
    let end = |lines: &[&str]| {
        let mut all = vec!["UID:u1", "DTSTART:20261102T090000Z"];
        all.extend(lines);
        let found = events(&object("", &[&all]), utc(2026, 11, 1), utc(2026, 11, 3));
        found.first().map(|e| (e.end.hour, e.end.minute))
    };
    assert_eq!(end(&["DTEND:20261102T100000Z", "DURATION:PT3H"]), Some((10, 0)));
    assert_eq!(end(&["DURATION:PT1H30M"]), Some((10, 30)));
    // A negative length is no length: the meeting stays, ending as it starts.
    assert_eq!(end(&["DURATION:-PT1H"]), Some((9, 0)));
    assert_eq!(end(&["DTEND:20261102T080000Z"]), Some((9, 0)));
    assert_eq!(end(&["DURATION:soon"]), Some((9, 0)));
}

#[test]
fn a_whole_day_repeat_ends_on_the_date_of_until() {
    let text = object(
        "",
        &[&[
            "UID:u1",
            "DTSTART;VALUE=DATE:20261102",
            "RRULE:FREQ=DAILY;UNTIL=20261105",
        ]],
    );
    assert_eq!(
        days(&events(&text, utc(2026, 11, 1), utc(2026, 12, 1))),
        ["20261102", "20261103", "20261104", "20261105"]
    );
}

#[test]
fn a_moved_occurrence_named_in_utc_is_found_across_the_change_to_summer_time() {
    // At 03:30 on 29 March 2026 Berlin is already on summer time: 01:30 UTC. Read with the winter
    // offset of the guess, the same instant would be 02:30.
    let text = object(
        BERLIN,
        &[
            &[
                "UID:u1",
                "DTSTART;TZID=Europe/Berlin:20260327T033000",
                "RRULE:FREQ=DAILY;COUNT=4",
            ],
            &[
                "UID:u1",
                "RECURRENCE-ID:20260329T013000Z",
                "DTSTART;TZID=Europe/Berlin:20260329T100000",
            ],
        ],
    );
    let found = events(&text, utc(2026, 3, 26), utc(2026, 4, 1));
    assert_eq!(
        starts(&found),
        ["20260327 03:30", "20260328 03:30", "20260329 10:00", "20260330 03:30"]
    );
    assert_eq!(found[2].id, format!("{HREF}#20260329T033000"));
}

#[test]
fn a_window_takes_what_starts_at_its_start_and_not_what_starts_at_its_end() {
    let shown = |lines: &[&str], from, to| {
        let mut all = vec!["UID:u1"];
        all.extend(lines);
        events(&object("", &[&all]), from, to).len()
    };
    let instant = ["DTSTART:20261102T000000Z"];
    assert_eq!(shown(&instant, utc(2026, 11, 2), utc(2026, 11, 3)), 1);
    assert_eq!(shown(&instant, utc(2026, 11, 1), utc(2026, 11, 2)), 0);
    let before = ["DTSTART:20261101T230000Z", "DTEND:20261102T000000Z"];
    assert_eq!(shown(&before, utc(2026, 11, 2), utc(2026, 11, 3)), 0);
    assert_eq!(shown(&before, utc(2026, 11, 1), utc(2026, 11, 2)), 1);
}

#[test]
fn a_huge_interval_leaves_the_first_occurrence_alone() {
    for freq in ["DAILY", "WEEKLY", "MONTHLY", "YEARLY"] {
        for interval in ["4294967295", "2000000000"] {
            let rule = format!("RRULE:FREQ={freq};INTERVAL={interval}");
            let text = object(
                MOSCOW,
                &[&[
                    "UID:u1",
                    "DTSTART;TZID=Russian Standard Time:20261102T100000",
                    rule.as_str(),
                ]],
            );
            let found = events(&text, utc(2026, 11, 1), utc(9999, 1, 1));
            assert_eq!(days(&found), ["20261102"], "{rule}");
        }
    }
}

#[test]
fn a_meeting_keeps_its_description_and_the_link_into_its_call() {
    let text = object(
        "",
        &[&[
            "UID:u1",
            "SUMMARY:Созвон",
            "DTSTART:20261102T090000Z",
            "DTEND:20261102T100000Z",
            "DESCRIPTION:Повестка\\nВики: https://wiki.corp.example/x",
            "X-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij",
        ]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 3));
    let [one] = found.as_slice() else {
        panic!("one meeting expected, got {found:?}");
    };
    assert_eq!(one.link.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
    assert_eq!(
        one.description.as_deref(),
        Some("Повестка\nВики: https://wiki.corp.example/x")
    );
}

#[test]
fn a_description_google_wrote_as_html_reads_as_text() {
    let text = object(
        "",
        &[&[
            "UID:u1",
            "SUMMARY:Созвон",
            "DTSTART:20261102T090000Z",
            "DTEND:20261102T100000Z",
            r#"DESCRIPTION:Повестка<br>Ссылка: <a href="https://meet.google.com/abc-defg-hij">Google Meet</a>"#,
        ]],
    );
    let found = events(&text, utc(2026, 11, 1), utc(2026, 11, 3));
    let [one] = found.as_slice() else {
        panic!("one meeting expected, got {found:?}");
    };
    assert_eq!(
        one.description.as_deref(),
        Some("Повестка\nСсылка: Google Meet (https://meet.google.com/abc-defg-hij)")
    );
    assert_eq!(one.link.as_deref(), Some("https://meet.google.com/abc-defg-hij"));
}
