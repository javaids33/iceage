use std::collections::BTreeSet;
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, TimeZone, Timelike, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::{IceAgeError, Result};

static RATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^rate\(\s*(\d+)\s+(minute|minutes|hour|hours|day|days)\s*\)$")
        .expect("valid rate regex")
});
static EVERY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^@every\s+(\d+)\s*([smhd])$").expect("valid every regex"));
static EB_CRON_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^cron\((.+)\)$").expect("valid eb cron regex"));

fn macro_expr(s: &str) -> Option<&'static str> {
    match s {
        "@yearly" | "@annually" => Some("0 0 1 1 *"),
        "@monthly" => Some("0 0 1 * *"),
        "@weekly" => Some("0 0 * * 0"),
        "@daily" | "@midnight" => Some("0 0 * * *"),
        "@hourly" => Some("0 * * * *"),
        _ => None,
    }
}

fn unit_seconds(u: &str) -> Option<i64> {
    match u {
        "s" => Some(1),
        "m" | "minute" | "minutes" => Some(60),
        "h" | "hour" | "hours" => Some(3600),
        "d" | "day" | "days" => Some(86400),
        _ => None,
    }
}

const DOW_NAMES: &[(&str, i32)] = &[
    ("SUN", 0),
    ("MON", 1),
    ("TUE", 2),
    ("WED", 3),
    ("THU", 4),
    ("FRI", 5),
    ("SAT", 6),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleKind {
    Rate,
    Cron,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub raw: String,
    pub kind: ScheduleKind,
    pub interval_seconds: Option<i64>,
    pub minutes: BTreeSet<u32>,
    pub hours: BTreeSet<u32>,
    pub days: BTreeSet<u32>,
    pub months: BTreeSet<u32>,
    pub dows: BTreeSet<u32>, // 0=Sun..6=Sat
    pub dom_restricted: bool,
    pub dow_restricted: bool,
    pub eventbridge: String,
}

impl Schedule {
    pub fn matches_day(&self, when: DateTime<Utc>) -> bool {
        // chrono weekday().num_days_from_sunday() is already 0=Sun..6=Sat
        let unix_dow = when.weekday().num_days_from_sunday();
        let dom_ok = self.days.contains(&when.day());
        let dow_ok = self.dows.contains(&unix_dow);
        if self.dom_restricted && self.dow_restricted {
            dom_ok || dow_ok
        } else {
            dom_ok && dow_ok
        }
    }

    pub fn matches(&self, when: DateTime<Utc>) -> Result<bool> {
        if self.kind != ScheduleKind::Cron {
            return Err(IceAgeError::Cron(
                "matches() only applies to cron schedules".into(),
            ));
        }
        Ok(self.minutes.contains(&when.minute())
            && self.hours.contains(&when.hour())
            && self.months.contains(&when.month())
            && self.matches_day(when))
    }
}

fn parse_field(
    field: &str,
    lo: i32,
    hi: i32,
    is_dow: bool,
    aws_dow: bool,
) -> Result<BTreeSet<u32>> {
    let mut f = field.trim().to_uppercase();
    if f == "*" || f == "?" {
        return Ok((lo..=hi).map(|v| v as u32).collect());
    }
    if is_dow {
        for (name, num) in DOW_NAMES {
            let rep = if aws_dow { num + 1 } else { *num };
            f = f.replace(name, &rep.to_string());
        }
    }
    let mut values = BTreeSet::new();
    for part in f.split(',') {
        let (base, step) = if let Some((b, step_s)) = part.split_once('/') {
            let st: i32 = step_s
                .parse()
                .map_err(|_| IceAgeError::Cron(format!("invalid cron step: {part:?}")))?;
            if st <= 0 {
                return Err(IceAgeError::Cron(format!(
                    "step must be positive: {part:?}"
                )));
            }
            (b, st)
        } else {
            (part, 1)
        };

        if base == "*" || base == "?" {
            let mut v = lo;
            while v <= hi {
                values.insert(v as u32);
                v += step;
            }
            continue;
        }

        let (start, end) = if let Some((a, b)) = base.split_once('-') {
            let s: i32 = a
                .parse()
                .map_err(|_| IceAgeError::Cron(format!("invalid range start: {part:?}")))?;
            let e: i32 = b
                .parse()
                .map_err(|_| IceAgeError::Cron(format!("invalid range end: {part:?}")))?;
            (s, e)
        } else {
            let s: i32 = base
                .parse()
                .map_err(|_| IceAgeError::Cron(format!("invalid cron value: {part:?}")))?;
            let e = if part.contains('/') {
                if aws_dow {
                    hi + 1
                } else {
                    hi
                }
            } else {
                s
            };
            (s, e)
        };

        if is_dow && aws_dow {
            if start < 1 || end > 7 || start > end {
                return Err(IceAgeError::Cron(format!(
                    "EventBridge DOW out of range [1,7]: {part:?}"
                )));
            }
            let mut v = start;
            while v <= end {
                values.insert((v - 1) as u32);
                v += step;
            }
        } else if is_dow {
            if start < 0 || end > 7 || start > end {
                return Err(IceAgeError::Cron(format!(
                    "UNIX DOW out of range [0,7]: {part:?}"
                )));
            }
            let mut v = start;
            while v <= end {
                values.insert((v % 7) as u32);
                v += step;
            }
        } else {
            if start < lo || end > hi || start > end {
                return Err(IceAgeError::Cron(format!(
                    "value out of range [{lo},{hi}]: {part:?}"
                )));
            }
            let mut v = start;
            while v <= end {
                values.insert(v as u32);
                v += step;
            }
        }
    }
    if values.is_empty() {
        return Err(IceAgeError::Cron(format!("empty cron field: {field:?}")));
    }
    Ok(values)
}

fn shift_unix_dow_token(token: &str) -> Result<String> {
    let t = token.trim().to_uppercase();
    if DOW_NAMES.iter().any(|(name, _)| *name == t) {
        return Ok(t);
    }
    let n: i32 = t
        .parse()
        .map_err(|_| IceAgeError::Cron(format!("invalid UNIX DOW token: {token:?}")))?;
    if !(0..=7).contains(&n) {
        return Err(IceAgeError::Cron(format!(
            "UNIX DOW out of range [0,7]: {token:?}"
        )));
    }
    Ok(((n % 7) + 1).to_string())
}

fn unix_dow_to_eventbridge(dow_field: &str) -> Result<String> {
    let f = dow_field.trim().to_uppercase();
    if f == "*" || f == "?" {
        return Ok("?".to_string());
    }
    let mut parts = Vec::new();
    for part in f.split(',') {
        let (base, step) = if let Some((b, s)) = part.split_once('/') {
            (b, Some(s))
        } else {
            (part, None)
        };
        let conv = if base == "*" || base == "?" {
            "*".to_string()
        } else if let Some((a, b)) = base.split_once('-') {
            format!("{}-{}", shift_unix_dow_token(a)?, shift_unix_dow_token(b)?)
        } else {
            shift_unix_dow_token(base)?
        };
        if let Some(st) = step {
            parts.push(format!("{conv}/{st}"));
        } else {
            parts.push(conv);
        }
    }
    Ok(parts.join(","))
}

pub fn parse(expr: &str) -> Result<Schedule> {
    let cleaned = expr.trim();
    if cleaned.is_empty() {
        return Err(IceAgeError::Cron("schedule expression is empty".into()));
    }
    let lower = cleaned.to_lowercase();
    if let Some(expanded) = macro_expr(&lower) {
        return parse(expanded);
    }
    if let Some(caps) = RATE_RE.captures(cleaned) {
        let n: i64 = caps[1]
            .parse()
            .map_err(|_| IceAgeError::Cron(format!("invalid rate count: {expr:?}")))?;
        if n <= 0 {
            return Err(IceAgeError::Cron(format!(
                "rate must be positive: {expr:?}"
            )));
        }
        let unit = caps[2].to_lowercase();
        let secs = n * unit_seconds(&unit).unwrap();
        let plural = if unit.ends_with('s') {
            unit
        } else {
            format!("{unit}s")
        };
        let eb_unit = if n == 1 {
            plural.trim_end_matches('s').to_string()
        } else {
            plural
        };
        return Ok(Schedule {
            raw: cleaned.to_string(),
            kind: ScheduleKind::Rate,
            interval_seconds: Some(secs),
            minutes: BTreeSet::new(),
            hours: BTreeSet::new(),
            days: BTreeSet::new(),
            months: BTreeSet::new(),
            dows: BTreeSet::new(),
            dom_restricted: false,
            dow_restricted: false,
            eventbridge: format!("rate({n} {eb_unit})"),
        });
    }
    if let Some(caps) = EVERY_RE.captures(cleaned) {
        let n: i64 = caps[1]
            .parse()
            .map_err(|_| IceAgeError::Cron(format!("invalid interval: {expr:?}")))?;
        if n <= 0 {
            return Err(IceAgeError::Cron(format!(
                "interval must be positive: {expr:?}"
            )));
        }
        let unit = caps[2].to_lowercase();
        let secs = n * unit_seconds(&unit).unwrap();
        let eb = if unit == "s" {
            if secs >= 60 && secs % 60 == 0 {
                let mins = secs / 60;
                format!(
                    "rate({mins} {})",
                    if mins == 1 { "minute" } else { "minutes" }
                )
            } else {
                String::new()
            }
        } else {
            let base = match unit.as_str() {
                "m" => "minute",
                "h" => "hour",
                "d" => "day",
                _ => "",
            };
            let u = if n == 1 {
                base.to_string()
            } else {
                format!("{base}s")
            };
            format!("rate({n} {u})")
        };
        return Ok(Schedule {
            raw: cleaned.to_string(),
            kind: ScheduleKind::Rate,
            interval_seconds: Some(secs),
            minutes: BTreeSet::new(),
            hours: BTreeSet::new(),
            days: BTreeSet::new(),
            months: BTreeSet::new(),
            dows: BTreeSet::new(),
            dom_restricted: false,
            dow_restricted: false,
            eventbridge: eb,
        });
    }

    let (minute_f, hour_f, dom_f, month_f, dow_f, aws_dow, eb) =
        if let Some(caps) = EB_CRON_RE.captures(cleaned) {
            let fields: Vec<&str> = caps[1].split_whitespace().collect();
            if fields.len() != 6 {
                return Err(IceAgeError::Cron(format!(
                    "EventBridge cron() requires 6 fields, got {}: {expr:?}",
                    fields.len()
                )));
            }
            (
                fields[0].to_string(),
                fields[1].to_string(),
                fields[2].to_string(),
                fields[3].to_string(),
                fields[4].to_string(),
                true,
                cleaned.to_string(),
            )
        } else {
            let fields: Vec<&str> = cleaned.split_whitespace().collect();
            if fields.len() != 5 {
                return Err(IceAgeError::Cron(format!(
                    "cron expression requires 5 fields, got {}: {expr:?}",
                    fields.len()
                )));
            }
            let (m, h, dom, mon, dow) = (fields[0], fields[1], fields[2], fields[3], fields[4]);
            let dom_star = matches!(dom.trim(), "*" | "?");
            let dow_star = matches!(dow.trim(), "*" | "?");
            let eb = if dom_star && dow_star {
                format!("cron({m} {h} * {mon} ? *)")
            } else if dom_star {
                format!("cron({m} {h} ? {mon} {} *)", unix_dow_to_eventbridge(dow)?)
            } else if dow_star {
                format!("cron({m} {h} {dom} {mon} ? *)")
            } else {
                String::new()
            };
            (
                m.to_string(),
                h.to_string(),
                dom.to_string(),
                mon.to_string(),
                dow.to_string(),
                false,
                eb,
            )
        };

    Ok(Schedule {
        raw: cleaned.to_string(),
        kind: ScheduleKind::Cron,
        interval_seconds: None,
        minutes: parse_field(&minute_f, 0, 59, false, false)?,
        hours: parse_field(&hour_f, 0, 23, false, false)?,
        days: parse_field(&dom_f, 1, 31, false, false)?,
        months: parse_field(&month_f, 1, 12, false, false)?,
        dows: parse_field(&dow_f, 0, 6, true, aws_dow)?,
        dom_restricted: !matches!(dom_f.trim(), "*" | "?"),
        dow_restricted: !matches!(dow_f.trim(), "*" | "?"),
        eventbridge: eb,
    })
}

fn truncate_to_minute(dt: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute(), 0)
        .unwrap()
}

pub fn previous_fire(expr: &str, now: Option<DateTime<Utc>>) -> Result<DateTime<Utc>> {
    let sched = parse(expr)?;
    let cur = now.unwrap_or_else(Utc::now);
    if sched.kind == ScheduleKind::Rate {
        return Ok(cur - Duration::seconds(sched.interval_seconds.unwrap()));
    }
    let mut probe = truncate_to_minute(cur);
    let limit = probe - Duration::days(366);
    while probe >= limit {
        if !sched.months.contains(&probe.month()) {
            let day1 = Utc
                .with_ymd_and_hms(probe.year(), probe.month(), 1, 0, 0, 0)
                .unwrap();
            probe = day1 - Duration::minutes(1);
            continue;
        }
        if !sched.matches_day(probe) {
            let day0 = Utc
                .with_ymd_and_hms(probe.year(), probe.month(), probe.day(), 0, 0, 0)
                .unwrap();
            probe = day0 - Duration::minutes(1);
            continue;
        }
        if !sched.hours.contains(&probe.hour()) {
            let hr0 = Utc
                .with_ymd_and_hms(probe.year(), probe.month(), probe.day(), probe.hour(), 0, 0)
                .unwrap();
            probe = hr0 - Duration::minutes(1);
            continue;
        }
        if sched.minutes.contains(&probe.minute()) {
            return Ok(probe);
        }
        probe -= Duration::minutes(1);
    }
    Err(IceAgeError::Cron(format!(
        "no scheduled fire time within 1 year before {} for {expr:?}",
        cur.to_rfc3339()
    )))
}

pub fn next_fire(
    expr: &str,
    now: Option<DateTime<Utc>>,
    last_run_ms: Option<i64>,
) -> Result<DateTime<Utc>> {
    let sched = parse(expr)?;
    let cur = now.unwrap_or_else(Utc::now);
    if sched.kind == ScheduleKind::Rate {
        let secs = sched.interval_seconds.unwrap();
        if let Some(ms) = last_run_ms {
            if let Some(base) = DateTime::from_timestamp_millis(ms) {
                let nxt = base + Duration::seconds(secs);
                if nxt > cur {
                    return Ok(nxt);
                }
            }
        }
        return Ok(cur + Duration::seconds(secs));
    }

    let mut probe = truncate_to_minute(cur) + Duration::minutes(1);
    let limit = probe + Duration::days(366);
    while probe <= limit {
        if !sched.months.contains(&probe.month()) {
            let (year, month) = if probe.month() == 12 {
                (probe.year() + 1, 1)
            } else {
                (probe.year(), probe.month() + 1)
            };
            probe = Utc.with_ymd_and_hms(year, month, 1, 0, 0, 0).unwrap();
            continue;
        }
        if !sched.matches_day(probe) {
            let day0 = Utc
                .with_ymd_and_hms(probe.year(), probe.month(), probe.day(), 0, 0, 0)
                .unwrap();
            probe = day0 + Duration::days(1);
            continue;
        }
        if !sched.hours.contains(&probe.hour()) {
            let hr0 = Utc
                .with_ymd_and_hms(probe.year(), probe.month(), probe.day(), probe.hour(), 0, 0)
                .unwrap();
            probe = hr0 + Duration::hours(1);
            continue;
        }
        if sched.minutes.contains(&probe.minute()) {
            return Ok(probe);
        }
        probe += Duration::minutes(1);
    }
    Err(IceAgeError::Cron(format!(
        "no scheduled fire time within 1 year after {} for {expr:?}",
        cur.to_rfc3339()
    )))
}

pub fn is_due(expr: &str, last_run_ms: Option<i64>, now: Option<DateTime<Utc>>) -> Result<bool> {
    let Some(ms) = last_run_ms else {
        return Ok(true);
    };
    let sched = parse(expr)?;
    let cur = now.unwrap_or_else(Utc::now);
    let last_run = DateTime::from_timestamp_millis(ms)
        .ok_or_else(|| IceAgeError::Cron(format!("invalid last_run_ms {ms}")))?;
    if sched.kind == ScheduleKind::Rate {
        return Ok((cur - last_run).num_seconds() >= sched.interval_seconds.unwrap());
    }
    Ok(last_run < previous_fire(expr, Some(cur))?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleStatus {
    pub configured: bool,
    pub expr: Option<String>,
    pub eventbridge: Option<String>,
    pub due: bool,
    pub last_run: Option<String>,
    pub prev_fire: Option<String>,
    pub next_fire: Option<String>,
    pub seconds_until_next: Option<i64>,
}

pub fn status(
    expr: Option<&str>,
    last_run_ms: Option<i64>,
    now: Option<DateTime<Utc>>,
) -> Result<ScheduleStatus> {
    let Some(expr_str) = expr else {
        return Ok(ScheduleStatus {
            configured: false,
            expr: None,
            eventbridge: None,
            due: false,
            last_run: None,
            prev_fire: None,
            next_fire: None,
            seconds_until_next: None,
        });
    };
    let cur = now.unwrap_or_else(Utc::now);
    let sched = parse(expr_str)?;
    let prev = previous_fire(expr_str, Some(cur))?;
    let nxt = next_fire(expr_str, Some(cur), last_run_ms)?;
    let due = is_due(expr_str, last_run_ms, Some(cur))?;
    let last_dt = last_run_ms.and_then(DateTime::from_timestamp_millis);
    Ok(ScheduleStatus {
        configured: true,
        expr: Some(expr_str.to_string()),
        eventbridge: Some(if sched.eventbridge.is_empty() {
            "custom (non-EventBridge)".to_string()
        } else {
            sched.eventbridge
        }),
        due,
        last_run: last_dt.map(|d| d.to_rfc3339()),
        prev_fire: Some(prev.to_rfc3339()),
        next_fire: Some(nxt.to_rfc3339()),
        seconds_until_next: Some((nxt - cur).num_seconds().max(0)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_macros_every_and_eventbridge() {
        let s1 = parse("*/5 * * * *").unwrap();
        assert_eq!(s1.kind, ScheduleKind::Cron);
        assert_eq!(s1.eventbridge, "cron(*/5 * * * ? *)");
        assert!(s1.minutes.contains(&0) && s1.minutes.contains(&55));

        let s2 = parse("cron(0 6 * * ? *)").unwrap();
        assert_eq!(s2.hours, BTreeSet::from([6]));
        assert_eq!(s2.minutes, BTreeSet::from([0]));

        let s3 = parse("rate(15 minutes)").unwrap();
        assert_eq!(s3.kind, ScheduleKind::Rate);
        assert_eq!(s3.interval_seconds, Some(900));
        assert_eq!(s3.eventbridge, "rate(15 minutes)");

        let s4 = parse("@weekly").unwrap();
        assert_eq!(s4.dows, BTreeSet::from([0])); // Sunday

        let s5 = parse("@every 2h").unwrap();
        assert_eq!(s5.interval_seconds, Some(7200));
        assert_eq!(s5.eventbridge, "rate(2 hours)");
    }

    #[test]
    fn unix_dow_7_and_eventbridge_dow_shift() {
        let u = parse("0 12 * * 7").unwrap();
        assert_eq!(u.dows, BTreeSet::from([0])); // 7 -> Sun (0)
        assert_eq!(u.eventbridge, "cron(0 12 ? * 1 *)"); // Sun is 1 in EventBridge

        let eb = parse("cron(0 12 ? * 1 *)").unwrap();
        assert_eq!(eb.dows, BTreeSet::from([0]));
    }

    #[test]
    fn due_and_next_fire_behavior() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 12, 30).unwrap();
        let prev = previous_fire("*/5 * * * *", Some(now)).unwrap();
        assert_eq!(prev, Utc.with_ymd_and_hms(2026, 12, 20, 10, 10, 0).unwrap());

        let nxt = next_fire("*/5 * * * *", Some(now), None).unwrap();
        assert_eq!(nxt, Utc.with_ymd_and_hms(2026, 12, 20, 10, 15, 0).unwrap());

        let last_ok = Utc.with_ymd_and_hms(2026, 12, 20, 10, 10, 5).unwrap();
        assert!(!is_due("*/5 * * * *", Some(last_ok.timestamp_millis()), Some(now)).unwrap());

        let last_old = Utc.with_ymd_and_hms(2026, 12, 20, 10, 9, 59).unwrap();
        assert!(is_due("*/5 * * * *", Some(last_old.timestamp_millis()), Some(now)).unwrap());

        assert!(is_due("rate(15 minutes)", None, Some(now)).unwrap());
    }
}
