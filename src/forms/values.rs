//! What the text of an `<input>` stands for: numbers, dates and times, and the text a page reads
//! when what was typed is no such value.

use super::input_type;
use crate::dom::Node;

const DAY: f64 = 86_400_000.0;
/// Weeks start on Monday, and the first of 1970 began three days before it.
const FIRST_WEEK: f64 = -3.0 * DAY;

/// A number written as the HTML standard has them: no plus sign, no spaces, no `1.`.
pub fn number(text: &str) -> Option<f64> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text, None),
    };
    let mantissa = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let written = match mantissa.split_once('.') {
        Some((whole, part)) => (whole.is_empty() || digits(whole)) && digits(part),
        None => digits(mantissa),
    };
    let powered = exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if !written || !powered {
        return None;
    }
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn field(text: &str, width: usize) -> Option<i64> {
    let sized = if width == 4 { text.len() >= 4 && text.len() <= 6 } else { text.len() == width };
    (sized && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

fn leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Days from 1970-01-01 to a day of the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn month(text: &str) -> Option<(i64, i64)> {
    let (year, month) = text.split_once('-')?;
    let (year, month) = (field(year, 4)?, field(month, 2)?);
    (year > 0 && (1..=12).contains(&month)).then_some((year, month))
}

fn date(text: &str) -> Option<f64> {
    let (before, day) = text.rsplit_once('-')?;
    let ((year, month), day) = (month(before)?, field(day, 2)?);
    let last = match month {
        2 => 28 + i64::from(leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=last).contains(&day).then(|| days(year, month, day) as f64 * DAY)
}

fn week(text: &str) -> Option<f64> {
    let (year, week) = text.split_once("-W")?;
    let (year, week) = (field(year, 4)?, field(week, 2)?);
    // The week with January 4th in it is the first; a year of 53 weeks begins or ends on a Thursday.
    let start = |year: i64| {
        let fourth = days(year, 1, 4);
        fourth - (fourth + 3).rem_euclid(7)
    };
    let weeks = (start(year + 1) - start(year)) / 7;
    (year > 0 && (1..=weeks).contains(&week)).then(|| (start(year) + (week - 1) * 7) as f64 * DAY)
}

fn time(text: &str) -> Option<f64> {
    let mut parts = text.split(':');
    let (hour, minute, second) = (field(parts.next()?, 2)?, field(parts.next()?, 2)?, parts.next().unwrap_or("00"));
    let (second, part) = match second.split_once('.') {
        Some((second, part)) => (second, if (1..=3).contains(&part.len()) { field(part, part.len())? * [100, 10, 1][part.len() - 1] } else { return None }),
        None => (second, 0),
    };
    let second = field(second, 2)?;
    (parts.next().is_none() && hour < 24 && minute < 60 && second < 60).then_some((((hour * 60 + minute) * 60 + second) * 1000 + part) as f64)
}

fn moment(text: &str) -> Option<f64> {
    let (day, hour) = text.split_once(['T', ' '])?;
    Some(date(day)? + time(hour)?)
}

/// The number the text of a control of this type stands for: milliseconds for dates and times,
/// months for months. None for text that is no value of the type, and for types that have none.
pub fn reads_as(kind: &str, text: &str) -> Option<f64> {
    match kind {
        "number" | "range" => number(text),
        "date" => date(text),
        "month" => month(text).map(|(year, month)| ((year - 1970) * 12 + month - 1) as f64),
        "week" => week(text),
        "time" => time(text),
        "datetime-local" => moment(text),
        _ => None,
    }
}

/// Whether values of this type have an order, so that `min`, `max` and `step` mean something.
pub fn is_counted(kind: &str) -> bool {
    matches!(kind, "number" | "range" | "date" | "month" | "week" | "time" | "datetime-local")
}

/// The lowest and highest value the control asks for.
pub fn limits(node: &Node, kind: &str) -> (Option<f64>, Option<f64>) {
    let bound = |name: &str| node.get_attribute(name).and_then(|text| reads_as(kind, text.trim()));
    let range = kind == "range";
    (bound("min").or(range.then_some(0.0)), bound("max").or(range.then_some(100.0)))
}

/// The distance between allowed values. None when any value will do.
fn step(node: &Node, kind: &str) -> Option<f64> {
    let (unit, usual) = match kind {
        "date" => (DAY, 1.0),
        "week" => (7.0 * DAY, 1.0),
        "time" | "datetime-local" => (1000.0, 60.0),
        _ => (1.0, 1.0),
    };
    let asked = node.get_attribute("step").map(str::trim).unwrap_or("");
    if asked.eq_ignore_ascii_case("any") {
        return None;
    }
    Some(number(asked).filter(|step| *step > 0.0).unwrap_or(usual) * unit)
}

/// Whether `value` lies between two steps. `default` is the value the control was written with.
pub fn off_step(node: &Node, kind: &str, value: f64, default: Option<&str>) -> bool {
    let Some(step) = step(node, kind) else { return false };
    let base = node
        .get_attribute("min")
        .and_then(|min| reads_as(kind, min.trim()))
        .or_else(|| default.and_then(|text| reads_as(kind, text.trim())))
        .unwrap_or(if kind == "week" { FIRST_WEEK } else { 0.0 });
    let steps = (value - base) / step;
    (steps - steps.round()).abs() > 1e-7_f64.max(steps.abs() * 1e-12)
}

/// A range's value: on a step, inside its limits, the middle when it has none.
fn slid(node: &Node, text: &str) -> String {
    let (min, max) = limits(node, "range");
    let min = min.unwrap_or(0.0);
    let max = max.unwrap_or(100.0).max(min);
    let mut value = number(text).unwrap_or(min + (max - min) / 2.0).clamp(min, max);
    if let Some(step) = step(node, "range") {
        value = min + ((value - min) / step + 0.5).floor() * step;
        if value > max + 1e-9 {
            value -= step;
        }
        // What adding binary fractions leaves over is not part of the value.
        value = format!("{value:.10}").parse().unwrap_or(value);
    }
    format!("{value}")
}

/// The value a page reads from an `<input>` that holds `text`.
pub fn cleaned(node: &Node, text: &str) -> String {
    let kind = input_type(node);
    let one_line = || text.replace(['\n', '\r'], "");
    match kind.as_str() {
        "hidden" | "submit" | "reset" | "button" | "image" | "checkbox" | "radio" | "file" => text.to_string(),
        "url" | "email" => one_line().trim().to_string(),
        "range" => slid(node, text),
        "color" => {
            let hex = text.strip_prefix('#').is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
            if hex { text.to_ascii_lowercase() } else { "#000000".to_string() }
        }
        "datetime-local" if reads_as(&kind, text).is_some() => text.replacen(' ', "T", 1),
        kind if is_counted(kind) => if reads_as(kind, text).is_some() { text.to_string() } else { String::new() },
        _ => one_line(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_read_as_numbers_and_times() {
        assert_eq!(number("1e3"), Some(1000.0));
        assert_eq!(number("-.5"), Some(-0.5));
        for wrong in ["", "+1", "1.", "1,0", " 1", "e3", "1e", "NaN", "inf", "0x1"] {
            assert_eq!(number(wrong), None, "{wrong}");
        }
        assert_eq!(reads_as("date", "1970-01-02"), Some(DAY));
        assert_eq!(reads_as("date", "2020-02-29"), Some(1_582_934_400_000.0));
        assert_eq!(reads_as("date", "2021-02-29"), None);
        assert_eq!(reads_as("month", "1971-02"), Some(13.0));
        assert_eq!(reads_as("week", "1970-W01"), Some(FIRST_WEEK));
        assert!(reads_as("week", "2020-W53").is_some());
        assert_eq!(reads_as("week", "2021-W53"), None);
        assert_eq!(reads_as("time", "00:01:02.5"), Some(62_500.0));
        assert_eq!(reads_as("time", "24:00"), None);
        assert_eq!(reads_as("datetime-local", "1970-01-01T00:01"), Some(60_000.0));
        assert_eq!(reads_as("datetime-local", "2020-01-01"), None);
        assert_eq!(reads_as("date", "한국-글-날"), None);
    }
}
