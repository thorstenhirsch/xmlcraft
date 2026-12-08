//! `fn:current-dateTime()`, `fn:current-date()` and `fn:current-time()` come from one current dateTime of the dynamic context, in its
//! implicit timezone, and stay the same for the whole run (F&O 3.1 §9.9.3 and §16.3, XPath 3.1 §2.1.2). Issue #206: between local
//! and UTC midnight `xs:date(current-dateTime())` gave the UTC date while `current-date()` gave the local one (QT3
//! `fn-current-time-24`). The clock is fixed here through the engine's `DynamicContextBuilder::current_datetime`, so the tests do not
//! depend on the wall clock or the machine's timezone.

use chrono::{DateTime, FixedOffset};
use xee_interpreter::context::StaticContext;
use xot::Xot;

/// The string value of the one item `expression` returns, run with the current dateTime `now` (`None`: the wall clock), or the code
/// of the error it stops with.
fn try_run_at(now: Option<&str>, expression: &str) -> Result<String, String> {
    let program = xee_xpath_compiler::parse(StaticContext::default(), expression).map_err(|e| format!("{:?}", e.error))?;
    let mut builder = program.dynamic_context_builder();
    if let Some(now) = now {
        let now: DateTime<FixedOffset> = DateTime::parse_from_rfc3339(now).map_err(|e| format!("{now}: {e}"))?;
        builder.current_datetime(now);
    }
    let context = builder.build();
    let mut xot = Xot::new();
    let item = program.runnable(&context).one(&mut xot).map_err(|e| format!("{:?}", e.error))?;
    item.string_value(&xot).map_err(|e| format!("{e:?}"))
}

fn run_at(now: Option<&str>, expression: &str) -> String {
    try_run_at(now, expression).unwrap_or_else(|e| panic!("{expression}: {e}"))
}

/// Instants between local and UTC midnight (and around them), with positive and negative implicit timezones: each has a date and a
/// time in its own timezone that differ from the UTC ones.
const INSTANTS: [&str; 6] = [
    // 23:39 UTC on 2026-12-07 is already 2026-12-08 in CET (the run of #206).
    "2026-12-08T00:39:00+01:00",
    // Just before UTC midnight, the next day east of UTC.
    "2026-12-08T00:59:59.5+01:00",
    // Just after UTC midnight, still the previous day west of UTC.
    "2026-12-07T19:00:01-05:00",
    "2026-12-07T23:59:59-05:00",
    // A month and a year boundary.
    "2027-01-01T00:30:00+14:00",
    "2026-12-31T23:30:00-12:00",
];

#[test]
fn current_date_and_time_are_the_date_and_time_of_current_date_time() {
    for now in INSTANTS {
        for expression in [
            "current-date() = xs:date(current-dateTime())",
            "current-time() = xs:time(current-dateTime())",
            "current-date() eq xs:date(current-dateTime())",
            "current-time() eq xs:time(current-dateTime())",
            "string(current-date()) = string(xs:date(current-dateTime()))",
            "string(current-time()) = string(xs:time(current-dateTime()))",
            "timezone-from-date(current-date()) = implicit-timezone()",
            "timezone-from-time(current-time()) = implicit-timezone()",
            "timezone-from-dateTime(current-dateTime()) = implicit-timezone()",
            "current-dateTime() = dateTime(current-date(), current-time())",
        ] {
            assert_eq!(run_at(Some(now), expression), "true", "{expression} at {now}");
        }
    }
}

#[test]
fn the_values_are_those_of_the_implicit_timezone() {
    let now = Some("2026-12-08T00:39:00+01:00");
    assert_eq!(run_at(now, "string(current-dateTime())"), "2026-12-08T00:39:00+01:00");
    assert_eq!(run_at(now, "string(current-date())"), "2026-12-08+01:00");
    assert_eq!(run_at(now, "string(current-time())"), "00:39:00+01:00");
    assert_eq!(run_at(now, "string(xs:date(current-dateTime()))"), "2026-12-08+01:00");
    assert_eq!(run_at(now, "string(xs:time(current-dateTime()))"), "00:39:00+01:00");
    assert_eq!(run_at(now, "string(implicit-timezone())"), "PT1H");

    let now = Some("2026-12-07T19:00:01-05:00");
    assert_eq!(run_at(now, "string(current-date())"), "2026-12-07-05:00");
    assert_eq!(run_at(now, "string(xs:date(current-dateTime()))"), "2026-12-07-05:00");
    assert_eq!(run_at(now, "string(xs:time(current-dateTime()))"), "19:00:01-05:00");
    assert_eq!(run_at(now, "string(implicit-timezone())"), "-PT5H");
}

#[test]
fn a_date_time_stamp_keeps_its_local_date_and_time() {
    // The date and time of a dateTimeStamp are local to its timezone (XSD 1.1 Part 2 §3.3.7, §3.3.8), whether it is read from text
    // or cast from an xs:dateTime; casting it to xs:date or xs:time keeps them (F&O 3.1 §19.1.5.6).
    for (lexical, date, time) in [
        ("2026-12-08T00:39:00+01:00", "2026-12-08+01:00", "00:39:00+01:00"),
        ("2026-12-07T23:30:00+01:00", "2026-12-07+01:00", "23:30:00+01:00"),
        ("2026-12-07T19:00:01-05:00", "2026-12-07-05:00", "19:00:01-05:00"),
        ("2026-12-07T23:59:59.5-12:00", "2026-12-07-12:00", "23:59:59.5-12:00"),
        ("2026-12-07T12:00:00Z", "2026-12-07Z", "12:00:00Z"),
    ] {
        for stamp in [format!("xs:dateTimeStamp('{lexical}')"), format!("xs:dateTimeStamp(xs:dateTime('{lexical}'))")] {
            for (expression, expected) in [
                (format!("string({stamp})"), lexical),
                (format!("string(xs:date({stamp}))"), date),
                (format!("string(xs:time({stamp}))"), time),
                (format!("string(xs:dateTime({stamp}))"), lexical),
                (format!("{stamp} eq xs:dateTime('{lexical}')"), "true"),
            ] {
                assert_eq!(run_at(None, &expression), expected, "{expression}");
            }
        }
    }
    // The same instant in two timezones.
    assert_eq!(run_at(None, "xs:dateTimeStamp('2026-12-07T23:30:00+01:00') eq xs:dateTimeStamp('2026-12-07T22:30:00Z')"), "true");
    assert_eq!(run_at(None, "xs:dateTimeStamp('2026-12-07T19:00:00-05:00') eq xs:dateTimeStamp('2026-12-08T00:00:00Z')"), "true");
}

#[test]
fn a_date_time_stamp_that_leaves_the_range_once_made_utc_is_fodt0001() {
    // Making a local date and time UTC can leave chrono's range (years -262143 to 262142): that is FODT0001 (F&O 3.1 err:FODT0001,
    // overflow or underflow in a date/time operation), never a panic and never a value moved by its offset. Inside the range the value is kept.
    let fodt0001 = Err("FODT0001".to_owned());
    for (lexical, expected) in [
        ("-262143-01-01T00:00:00+14:00", fodt0001.clone()),
        ("262142-12-31T23:59:59-14:00", fodt0001),
        ("-9999-01-01T00:00:00+14:00", Ok("-9999-01-01T00:00:00+14:00".to_owned())),
        ("9999-12-31T23:59:59-14:00", Ok("9999-12-31T23:59:59-14:00".to_owned())),
    ] {
        for expression in [format!("string(xs:dateTimeStamp('{lexical}'))"), format!("string(xs:dateTimeStamp(xs:dateTime('{lexical}')))")] {
            assert_eq!(try_run_at(None, &expression), expected, "{expression}");
        }
    }
}

#[test]
fn the_current_date_time_is_stable_for_one_run() {
    // With the wall clock: the value is taken once for the run, however long the work between the calls takes.
    let expression = "let $before := current-dateTime(), $date := current-date(), $time := current-time() \
                      return count(1 to 200000) gt 0 and $before = current-dateTime() and $date = current-date() \
                      and $time = current-time() and $date = xs:date($before) and $time = xs:time($before)";
    assert_eq!(run_at(None, expression), "true");
    for now in INSTANTS {
        assert_eq!(run_at(Some(now), expression), "true", "at {now}");
    }
}
