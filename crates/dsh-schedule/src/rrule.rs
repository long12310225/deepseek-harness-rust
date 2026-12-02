//! Bounded RFC 5545 recurrence over UTC or explicit local wall time.
//!
//! Ports the supported subset of the oracle's `@deepseek-ai/dsh-util-time`
//! `RRule`: one DTSTART line, one RRULE line, the accepted BY parts, the
//! bounded enumeration cost, and the time-zone rules that resolve every
//! generated wall time to an actual instant. The expression text is kept as
//! written (trimmed), so a stored record round-trips.

use chrono::{Datelike, Months, NaiveDate, NaiveDateTime, Timelike};

use crate::instant::{
    self, MAX_FOUR_DIGIT_YEAR_MS, Zone, canonicalize_time_zone, four_digit_year_epoch,
    is_four_digit_year_instant,
};

/// Largest accepted COUNT; a longer finite recurrence uses UNTIL.
pub const MAX_RRULE_COUNT: u32 = 1_000;

/// Largest number of occurrences that one FREQ period may generate: every
/// minute of one week.
pub const MAX_PERIOD_CANDIDATES: i64 = 10_080;

/// Largest number of BYSETPOS values.
pub const MAX_SET_POSITIONS: usize = 31;

/// Earliest DTSTART and UNTIL year; the calendar reads earlier years as a
/// different century, so they are refused.
const MIN_RRULE_YEAR: i32 = 100;

/// Latest wall time an occurrence may carry (`9999-12-31T23:59:59Z`).
const LAST_RRULE_WALL_MS: i64 = 253_402_300_799_000;

const DAY_MS: i64 = 86_400_000;

/// One FREQ period of the accepted recurrence frequencies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frequency {
    /// Every `INTERVAL` minutes.
    Minutely,
    /// Every `INTERVAL` hours.
    Hourly,
    /// Every `INTERVAL` days.
    Daily,
    /// Every `INTERVAL` weeks, aligned to `WKST`.
    Weekly,
    /// Every `INTERVAL` months.
    Monthly,
    /// Every `INTERVAL` years.
    Yearly,
}

impl Frequency {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minutely => "MINUTELY",
            Self::Hourly => "HOURLY",
            Self::Daily => "DAILY",
            Self::Weekly => "WEEKLY",
            Self::Monthly => "MONTHLY",
            Self::Yearly => "YEARLY",
        }
    }
}

/// Why recurrence content cannot be evaluated by the bounded engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    /// The rule is malformed or unsupported.
    Syntax,
    /// The DTSTART time zone is unusable.
    TimeZone,
    /// The rule generates occurrences more densely than the engine accepts.
    Density,
}

/// One rejected rule with the oracle's stable diagnostic.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
pub struct RRuleRejection {
    /// Validation reason.
    pub reason: Rejection,
    /// Stable public diagnostic.
    pub detail: String,
}

impl RRuleRejection {
    fn syntax(detail: impl Into<String>) -> Self {
        Self {
            reason: Rejection::Syntax,
            detail: detail.into(),
        }
    }

    fn density(detail: impl Into<String>) -> Self {
        Self {
            reason: Rejection::Density,
            detail: detail.into(),
        }
    }
}

const SUPPORTED_PARTS: &str = "FREQ, INTERVAL, COUNT, UNTIL, WKST, BYSECOND, BYMINUTE, BYHOUR, BYDAY, BYMONTHDAY, BYYEARDAY, BYWEEKNO, BYMONTH, BYSETPOS";

const WEEKDAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

/// One numeric BY list and its accepted range; a range with a negative
/// minimum excludes zero.
#[derive(Clone, Copy, Debug)]
struct ListRange {
    min: i64,
    max: i64,
}

const LIST_RANGES: [(&str, ListRange); 8] = [
    ("BYSECOND", ListRange { min: 0, max: 59 }),
    ("BYMINUTE", ListRange { min: 0, max: 59 }),
    ("BYHOUR", ListRange { min: 0, max: 23 }),
    ("BYMONTHDAY", ListRange { min: -31, max: 31 }),
    (
        "BYYEARDAY",
        ListRange {
            min: -366,
            max: 366,
        },
    ),
    ("BYWEEKNO", ListRange { min: -53, max: 53 }),
    ("BYMONTH", ListRange { min: 1, max: 12 }),
    (
        "BYSETPOS",
        ListRange {
            min: -366,
            max: 366,
        },
    ),
];

/// One parsed BYDAY list and the entry counts the cost check uses.
type ByDaySelectors = (Vec<(Option<i32>, u8)>, ByDayCounts);

/// BYDAY entry counts; an ordinal entry such as `2TU` selects at most one day
/// of its month or year.
#[derive(Clone, Copy, Debug, Default)]
struct ByDayCounts {
    entries: usize,
    ordinals: usize,
}

/// Decoded RRULE values used by the combination and cost checks.
#[derive(Clone, Debug)]
struct RuleValues {
    frequency: Frequency,
    interval: i64,
    count: Option<u32>,
    /// UNTIL instant in epoch milliseconds.
    until: Option<i64>,
    week_start: u8,
    lists: Lists,
    by_day: Option<Vec<(Option<i32>, u8)>>,
    by_day_counts: Option<ByDayCounts>,
}

/// One numeric BY list, kept in input order.
#[derive(Clone, Debug, Default)]
struct Lists {
    by_second: Vec<i64>,
    by_minute: Vec<i64>,
    by_hour: Vec<i64>,
    by_monthday: Vec<i64>,
    by_yearday: Vec<i64>,
    by_weekno: Vec<i64>,
    by_month: Vec<i64>,
    by_set_pos: Vec<i64>,
}

impl Lists {
    fn get(&self, key: &str) -> Option<&Vec<i64>> {
        match key {
            "BYSECOND" => Some(&self.by_second),
            "BYMINUTE" => Some(&self.by_minute),
            "BYHOUR" => Some(&self.by_hour),
            "BYMONTHDAY" => Some(&self.by_monthday),
            "BYYEARDAY" => Some(&self.by_yearday),
            "BYWEEKNO" => Some(&self.by_weekno),
            "BYMONTH" => Some(&self.by_month),
            "BYSETPOS" => Some(&self.by_set_pos),
            _ => None,
        }
    }

    fn is_empty(&self) -> bool {
        self.by_second.is_empty()
            && self.by_minute.is_empty()
            && self.by_hour.is_empty()
            && self.by_monthday.is_empty()
            && self.by_yearday.is_empty()
            && self.by_weekno.is_empty()
            && self.by_month.is_empty()
            && self.by_set_pos.is_empty()
    }
}

/// One validated rule and its enumeration inputs.
#[derive(Clone, Debug)]
struct Prepared {
    /// Trimmed two-line input; stored records keep this text.
    normalized: String,
    /// Canonical zone; `UTC` when DTSTART ends in Z.
    zone: Zone,
    /// Canonical zone name.
    time_zone: String,
    /// DTSTART wall time as UTC-shaped epoch milliseconds.
    start_wall: i64,
    /// DTSTART wall time.
    start: NaiveDateTime,
    frequency: Frequency,
    interval: i64,
    week_start: u8,
    count: Option<u32>,
    /// UNTIL instant, or the latest four-digit-year instant.
    limit: i64,
    lists: Lists,
    by_day: Option<Vec<(Option<i32>, u8)>>,
}

/// Latest admitted occurrence and the first future occurrence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedOccurrence {
    /// Latest due UTC occurrence, never before the committed lower bound.
    pub occurrence_at: String,
    /// First strictly future UTC occurrence, omitted at exhaustion.
    pub next_scheduled_at: Option<String>,
}

/// Parsed two-line DTSTART/RRULE value with bounded occurrence arithmetic.
#[derive(Clone, Debug)]
pub struct RRule {
    prepared: Prepared,
}

impl RRule {
    /// Trimmed two-line expression; DTSTART owns the zone and recurrence
    /// anchor.
    #[must_use]
    pub fn expression(&self) -> &str {
        &self.prepared.normalized
    }

    /// Canonical zone from DTSTART, or `UTC` for a Z start.
    #[must_use]
    pub fn time_zone(&self) -> &str {
        &self.prepared.time_zone
    }

    /// The DTSTART anchor as an actual instant.
    #[must_use]
    pub fn start_instant(&self) -> Option<i64> {
        self.prepared.zone.resolve_local(self.prepared.start)
    }

    /// Validate syntax and enumeration cost before any occurrence search.
    ///
    /// # Errors
    ///
    /// Returns the oracle's syntax, zone, or density refusal.
    pub fn parse(
        expression: &str,
        reject_ineffective_set_positions: bool,
    ) -> Result<Self, RRuleRejection> {
        Ok(Self {
            prepared: prepare(expression, reject_ineffective_set_positions)?,
        })
    }

    /// First occurrence strictly after an explicit lower bound.
    ///
    /// Returns `None` at exhaustion or when the bound is outside the
    /// representable range, so a caller never sees an occurrence it cannot
    /// store.
    #[must_use]
    pub fn next(&self, after: i64) -> Option<String> {
        if !is_four_digit_year_instant(after) {
            return None;
        }
        let next = match self.prepared.count {
            None => self.scan_forward(after).next,
            Some(count) => self.count_window(after, count).next,
        }?;
        intent::format(next)
    }

    /// Latest due occurrence and first future occurrence, retaining the
    /// committed floor.
    ///
    /// # Errors
    ///
    /// Returns the stable error text when either instant is invalid or the
    /// decision precedes the committed occurrence.
    pub fn resolve(
        &self,
        scheduled_at: &str,
        accepted_at: i64,
    ) -> Result<ResolvedOccurrence, String> {
        let saved = four_digit_year_epoch(scheduled_at).map_err(|_| {
            "Recurrence decision must be representable and at or after its committed target"
                .to_owned()
        })?;
        if !is_four_digit_year_instant(accepted_at) || accepted_at < saved {
            return Err(
                "Recurrence decision must be representable and at or after its committed target"
                    .to_owned(),
            );
        }
        let window = match self.prepared.count {
            None => self.dispatch_window(saved, accepted_at),
            Some(count) => self.count_window(accepted_at, count),
        };
        let occurrence = window.latest.map_or(saved, |latest| latest.max(saved));
        let occurrence_at = intent::format(occurrence).ok_or_else(|| {
            "Recurrence decision must be representable and at or after its committed target"
                .to_owned()
        })?;
        Ok(ResolvedOccurrence {
            occurrence_at,
            next_scheduled_at: window.next.and_then(intent::format),
        })
    }

    /// Latest due occurrence at or before a decision, and the first occurrence
    /// after it.
    fn dispatch_window(&self, saved: i64, decision: i64) -> Window {
        let bound = decision.min(self.prepared.limit);
        let mut next = self.scan_forward(decision).next;
        if next.is_some_and(|instant| instant > self.prepared.limit) {
            next = None;
        }
        Window {
            latest: self.latest_due(saved, bound),
            next,
        }
    }

    /// Latest generated occurrence whose resolved instant is at or before the
    /// decision.
    ///
    /// A repeated wall time resolves to its earlier instant, so a wall time
    /// later than the decision's own wall time can still be due. The search
    /// window grows backwards from the decision until it reaches the committed
    /// target, which is always due.
    fn latest_due(&self, saved: i64, bound: i64) -> Option<i64> {
        let saved_wall = self.wall_of(saved);
        let bound_wall = self.wall_of(bound);
        let total = bound_wall.saturating_sub(saved_wall).max(DAY_MS);
        let mut span = 2 * DAY_MS;
        loop {
            let from_wall = bound_wall.saturating_sub(span).max(saved_wall);
            if let Some(latest) = self.scan_window_latest(from_wall, bound_wall, bound) {
                return Some(latest);
            }
            if from_wall == saved_wall {
                return None;
            }
            span = if span >= total {
                total
            } else {
                span.saturating_mul(2).min(total)
            };
        }
    }

    fn scan_window_latest(&self, from_wall: i64, bound_wall: i64, bound: i64) -> Option<i64> {
        // UTC offsets are shorter than one day, so no due wall time lies more
        // than one day after the decision's wall time.
        let ceiling = bound_wall.saturating_add(2 * DAY_MS);
        let mut latest = None;
        let mut period = self.period_of(from_wall);
        let mut iterations = 0;
        while period.wall <= ceiling {
            iterations += 1;
            if iterations > MAX_PERIOD_ITERATIONS {
                break;
            }
            let mut past_decision = false;
            for wall in self.candidates_in_period(period) {
                if wall < from_wall {
                    continue;
                }
                if wall > ceiling {
                    past_decision = true;
                    break;
                }
                let Some(instant) = self.instant_of_wall(wall) else {
                    continue;
                };
                if instant > bound {
                    past_decision = true;
                    break;
                }
                if latest.is_none_or(|current| instant > current) {
                    latest = Some(instant);
                }
            }
            if past_decision {
                break;
            }
            let Some(next) = self.next_period(period) else {
                break;
            };
            period = next;
        }
        latest
    }

    /// Enumerate distinct COUNT instances from DTSTART through the first
    /// occurrence after a decision.
    fn count_window(&self, decision: i64, count: u32) -> Window {
        let mut window = Window::default();
        let mut remaining = i64::from(count);
        let mut period = self.period_of(self.prepared.start_wall);
        let mut iterations = 0;
        'outer: loop {
            iterations += 1;
            if iterations > MAX_PERIOD_ITERATIONS {
                break;
            }
            for wall in self.candidates_in_period(period) {
                let Some(instant) = self.instant_of_wall(wall) else {
                    continue;
                };
                if instant > decision {
                    if instant <= MAX_FOUR_DIGIT_YEAR_MS {
                        window.next = Some(instant);
                    }
                    break 'outer;
                }
                if window.latest == Some(instant) {
                    continue;
                }
                window.latest = Some(instant);
                remaining -= 1;
                if remaining <= 0 {
                    break 'outer;
                }
            }
            let Some(next) = self.next_period(period) else {
                break;
            };
            period = next;
        }
        window
    }

    /// First occurrence strictly after `after`, scanning periods forward.
    fn scan_forward(&self, after: i64) -> Window {
        let mut window = Window::default();
        let mut period = self.period_of(self.wall_of(after));
        let mut iterations = 0;
        loop {
            iterations += 1;
            if iterations > MAX_PERIOD_ITERATIONS {
                break;
            }
            let candidates = self.candidates_in_period(period);
            for wall in candidates {
                let Some(instant) = self.instant_of_wall(wall) else {
                    continue;
                };
                if instant <= after {
                    continue;
                }
                if instant > self.prepared.limit || instant > MAX_FOUR_DIGIT_YEAR_MS {
                    return window;
                }
                window.next = Some(instant);
                return window;
            }
            let Some(next) = self.next_period(period) else {
                return window;
            };
            period = next;
        }
        window
    }

    fn wall_of(&self, instant: i64) -> i64 {
        let Some(local) = self.prepared.zone.local_of(instant) else {
            return instant;
        };
        instant::naive_to_instant(local)
    }

    fn instant_of_wall(&self, wall: i64) -> Option<i64> {
        if wall > LAST_RRULE_WALL_MS {
            return None;
        }
        let local = instant::instant_to_naive(wall)?;
        self.prepared.zone.resolve_local(local)
    }

    /// The start of the INTERVAL-aligned FREQ period containing a wall time.
    fn period_of(&self, wall: i64) -> Period {
        let prepared = &self.prepared;
        let start = prepared.start_wall;
        let aligned: Option<i64> = (|| match prepared.frequency {
            Frequency::Minutely => {
                let step = prepared.interval.saturating_mul(60_000);
                Some(floor_step(start, wall, step).max(start))
            }
            Frequency::Hourly => {
                let step = prepared.interval.saturating_mul(3_600_000);
                Some(floor_step(start, wall, step).max(start))
            }
            Frequency::Daily => {
                let step = prepared.interval;
                let origin = start.div_euclid(DAY_MS);
                Some(floor_step(origin, wall.div_euclid(DAY_MS), step).saturating_mul(DAY_MS))
            }
            Frequency::Weekly => {
                let origin = week_start_day(start.div_euclid(DAY_MS), prepared.week_start);
                let reference = week_start_day(wall.div_euclid(DAY_MS), prepared.week_start);
                Some(floor_step(origin, reference, 7 * prepared.interval).saturating_mul(DAY_MS))
            }
            Frequency::Monthly => {
                let origin = month_index(start)?;
                let reference = month_index(wall)?;
                let month = floor_step(origin, reference, prepared.interval);
                month_start(month).map(instant::naive_to_instant)
            }
            Frequency::Yearly => {
                let origin = year_of(start)?;
                let reference = year_of(wall)?;
                let year = floor_step(i64::from(origin), i64::from(reference), prepared.interval);
                let year = i32::try_from(year).ok()?;
                NaiveDate::from_ymd_opt(year, 1, 1).map(|date| {
                    instant::naive_to_instant(date.and_hms_opt(0, 0, 0).expect("midnight"))
                })
            }
        })();
        Period {
            wall: aligned.unwrap_or(start),
        }
    }

    fn next_period(&self, period: Period) -> Option<Period> {
        self.step_period(period, 1)
    }

    fn step_period(&self, period: Period, direction: i64) -> Option<Period> {
        let prepared = &self.prepared;
        let wall = match prepared.frequency {
            Frequency::Minutely => {
                let step = prepared
                    .interval
                    .checked_mul(60_000)?
                    .checked_mul(direction)?;
                period.wall.checked_add(step)?
            }
            Frequency::Hourly => {
                let step = prepared
                    .interval
                    .checked_mul(3_600_000)?
                    .checked_mul(direction)?;
                period.wall.checked_add(step)?
            }
            Frequency::Daily => {
                let days = prepared.interval.checked_mul(direction)?;
                let days = days.unsigned_abs();
                if days > MAX_STEP_DAYS {
                    return None;
                }
                let naive = instant::instant_to_naive(period.wall)?;
                let date = naive.date();
                let stepped = if direction > 0 {
                    date.checked_add_days(chrono::Days::new(days))?
                } else {
                    date.checked_sub_days(chrono::Days::new(days))?
                };
                instant::naive_to_instant(stepped.and_time(naive.time()))
            }
            Frequency::Weekly => {
                let days = prepared.interval.checked_mul(7)?.checked_mul(direction)?;
                let days = days.unsigned_abs();
                if days > MAX_STEP_DAYS {
                    return None;
                }
                let naive = instant::instant_to_naive(period.wall)?;
                let stepped = if direction > 0 {
                    naive.checked_add_signed(chrono::TimeDelta::days(i64::try_from(days).ok()?))?
                } else {
                    naive.checked_sub_signed(chrono::TimeDelta::days(i64::try_from(days).ok()?))?
                };
                instant::naive_to_instant(stepped)
            }
            Frequency::Monthly => {
                let months = prepared.interval.checked_mul(direction)?.unsigned_abs();
                let naive = instant::instant_to_naive(period.wall)?;
                let stepped = if direction > 0 {
                    naive
                        .date()
                        .checked_add_months(Months::new(u32::try_from(months).ok()?))?
                } else {
                    naive
                        .date()
                        .checked_sub_months(Months::new(u32::try_from(months).ok()?))?
                };
                instant::naive_to_instant(stepped.and_hms_opt(0, 0, 0).expect("midnight"))
            }
            Frequency::Yearly => {
                let months = prepared
                    .interval
                    .checked_mul(12)?
                    .checked_mul(direction)?
                    .unsigned_abs();
                let naive = instant::instant_to_naive(period.wall)?;
                let stepped = if direction > 0 {
                    naive
                        .date()
                        .checked_add_months(Months::new(u32::try_from(months).ok()?))?
                } else {
                    naive
                        .date()
                        .checked_sub_months(Months::new(u32::try_from(months).ok()?))?
                };
                instant::naive_to_instant(stepped.and_hms_opt(0, 0, 0).expect("midnight"))
            }
        };
        let naive = instant::instant_to_naive(wall)?;
        if naive.year() > 10_000 {
            return None;
        }
        Some(Period { wall })
    }

    /// The ascending, deduplicated occurrences of one FREQ period.
    fn candidates_in_period(&self, period: Period) -> Vec<i64> {
        let prepared = &self.prepared;
        let Some(period_naive) = instant::instant_to_naive(period.wall) else {
            return Vec::new();
        };
        if matches!(prepared.frequency, Frequency::Minutely | Frequency::Hourly) {
            return if period.wall >= prepared.start_wall {
                vec![period.wall]
            } else {
                Vec::new()
            };
        }
        let dates = self.period_dates(period_naive);
        let times = self.period_times();
        let mut candidates = Vec::new();
        for date in dates {
            for (hour, minute, second) in &times {
                let Some(naive) = date.and_hms_opt(
                    u32::try_from(*hour).unwrap_or(0),
                    u32::try_from(*minute).unwrap_or(0),
                    u32::try_from(*second).unwrap_or(0),
                ) else {
                    continue;
                };
                let wall = instant::naive_to_instant(naive);
                if wall < prepared.start_wall || wall > LAST_RRULE_WALL_MS {
                    continue;
                }
                candidates.push(wall);
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        self.apply_set_positions(candidates)
    }

    fn apply_set_positions(&self, candidates: Vec<i64>) -> Vec<i64> {
        let positions = &self.prepared.lists.by_set_pos;
        if positions.is_empty() {
            return candidates;
        }
        let length = i64::try_from(candidates.len()).unwrap_or(0);
        let mut selected: Vec<i64> = Vec::new();
        for position in positions {
            let index = if *position > 0 {
                position - 1
            } else {
                length + position
            };
            if index < 0 || index >= length {
                continue;
            }
            if let Some(value) = candidates.get(usize::try_from(index).unwrap_or(usize::MAX)) {
                selected.push(*value);
            }
        }
        selected.sort_unstable();
        selected.dedup();
        selected
    }

    /// The dates one period can select before the time-of-day expansion.
    fn period_dates(&self, period: NaiveDateTime) -> Vec<NaiveDate> {
        let prepared = &self.prepared;
        let all_dates: Vec<NaiveDate> = match prepared.frequency {
            Frequency::Daily => vec![period.date()],
            Frequency::Weekly => {
                let start = period.date();
                (0..7)
                    .filter_map(|offset| start.checked_add_days(chrono::Days::new(offset)))
                    .collect()
            }
            Frequency::Monthly => {
                let first = period.date().with_day(1).unwrap_or(period.date());
                (0..31)
                    .filter_map(|offset| first.checked_add_days(chrono::Days::new(offset)))
                    .filter(|date| date.month() == period.month())
                    .collect()
            }
            Frequency::Yearly => {
                let first = NaiveDate::from_ymd_opt(period.year(), 1, 1).unwrap_or(period.date());
                (0..366)
                    .filter_map(|offset| first.checked_add_days(chrono::Days::new(offset)))
                    .filter(|date| date.year() == period.year())
                    .collect()
            }
            Frequency::Minutely | Frequency::Hourly => vec![period.date()],
        };
        all_dates
            .into_iter()
            .filter(|date| self.date_matches(*date))
            .collect()
    }

    fn date_matches(&self, date: NaiveDate) -> bool {
        let prepared = &self.prepared;
        let lists = &prepared.lists;
        if !lists.by_month.is_empty()
            && !lists
                .by_month
                .iter()
                .any(|month| i64::from(date.month()) == *month)
        {
            return false;
        }
        if !lists.by_monthday.is_empty() && !matches_month_day(date, &lists.by_monthday) {
            return false;
        }
        if !lists.by_yearday.is_empty() && !matches_year_day(date, &lists.by_yearday) {
            return false;
        }
        if !lists.by_weekno.is_empty()
            && !matches_week_number(date, &lists.by_weekno, prepared.week_start)
        {
            return false;
        }
        match &prepared.by_day {
            None => true,
            Some(selectors) => selectors.iter().any(|(ordinal, weekday)| {
                if u8::try_from(date.weekday().num_days_from_monday()).unwrap_or(0) != *weekday {
                    return false;
                }
                match ordinal {
                    None => true,
                    Some(ordinal) => {
                        let (position, length) = match prepared.frequency {
                            Frequency::Monthly => {
                                (i64::from(date.day()), i64::from(days_in_month(date)))
                            }
                            Frequency::Yearly if lists.by_month.is_empty() => {
                                (i64::from(date.ordinal()), i64::from(days_in_year(date)))
                            }
                            Frequency::Yearly => {
                                (i64::from(date.day()), i64::from(days_in_month(date)))
                            }
                            _ => (i64::from(date.day()), i64::from(days_in_month(date))),
                        };
                        ordinal_matches(position, length, *ordinal)
                    }
                }
            }),
        }
    }

    /// The ascending times of one day.
    fn period_times(&self) -> Vec<(i64, i64, i64)> {
        let prepared = &self.prepared;
        let hours = &prepared.lists.by_hour;
        let minutes = &prepared.lists.by_minute;
        let seconds = &prepared.lists.by_second;
        let mut times = Vec::new();
        for hour in hours {
            for minute in minutes {
                for second in seconds {
                    times.push((*hour, *minute, *second));
                }
            }
        }
        times
    }
}

/// One FREQ period identified by its aligned wall time.
#[derive(Clone, Copy, Debug)]
struct Period {
    wall: i64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Window {
    latest: Option<i64>,
    next: Option<i64>,
}

const MAX_PERIOD_ITERATIONS: usize = 4_000_000;
/// Largest number of days one period step may cross (about 11,000 years).
const MAX_STEP_DAYS: u64 = 4_000_000;

fn prepare(
    expression: &str,
    reject_ineffective_set_positions: bool,
) -> Result<Prepared, RRuleRejection> {
    let (start_line, rule_line) = recurrence_lines(expression)?;
    let (time_zone, start) = parse_start(&start_line)?;
    let zone = Zone::parse(&time_zone).map_err(|_| RRuleRejection {
        reason: Rejection::TimeZone,
        detail: "TZID must be UTC or a valid IANA Area/Location name.".to_owned(),
    })?;
    if zone.resolve_local(start).is_none() {
        return Err(RRuleRejection::syntax(
            "DTSTART must be a real local date and time in its time zone.",
        ));
    }
    let parts = rule_parts(&rule_line)?;
    let values = rule_values(&parts)?;
    check_combination(&values)?;
    let with_defaults = apply_start_defaults(&values, start);
    let recurrence_values = rule_values(&with_defaults)?;
    check_cost(&recurrence_values, reject_ineffective_set_positions)?;
    let limit = values.until.unwrap_or(MAX_FOUR_DIGIT_YEAR_MS);
    Ok(Prepared {
        normalized: format!("{start_line}\n{rule_line}"),
        zone,
        time_zone,
        start_wall: instant::naive_to_instant(start),
        start,
        frequency: values.frequency,
        interval: values.interval,
        week_start: values.week_start,
        count: values.count,
        limit,
        lists: recurrence_values.lists,
        by_day: recurrence_values.by_day,
    })
}

fn recurrence_lines(value: &str) -> Result<(String, String), RRuleRejection> {
    let normalized = value.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let Some(start_line) = lines.first().copied() else {
        return Err(RRuleRejection::syntax(
            "rrule must contain one DTSTART line followed by one RRULE line.",
        ));
    };
    let Some(rule_line) = lines.get(1).copied() else {
        return Err(RRuleRejection::syntax(
            "rrule must contain one DTSTART line followed by one RRULE line.",
        ));
    };
    if lines.len() != 2 || !start_line.starts_with("DTSTART") || !rule_line.starts_with("RRULE:") {
        return Err(RRuleRejection::syntax(
            "rrule must contain one DTSTART line followed by one RRULE line.",
        ));
    }
    Ok((start_line.to_owned(), rule_line.to_owned()))
}

fn parse_start(line: &str) -> Result<(String, NaiveDateTime), RRuleRejection> {
    if let Some(rest) = line.strip_prefix("DTSTART:") {
        if is_basic_utc(rest) {
            let start = basic_time("DTSTART", &rest[..15])?;
            return Ok(("UTC".to_owned(), start));
        }
        return Err(RRuleRejection::syntax(
            "DTSTART must use UTC with Z or a local date-time with an explicit TZID.",
        ));
    }
    let Some(rest) = line.strip_prefix("DTSTART;TZID=") else {
        return Err(RRuleRejection::syntax(
            "DTSTART must use UTC with Z or a local date-time with an explicit TZID.",
        ));
    };
    let Some(separator) = rest.rfind(':') else {
        return Err(RRuleRejection::syntax(
            "DTSTART must use UTC with Z or a local date-time with an explicit TZID.",
        ));
    };
    let (zone_text, basic) = rest.split_at(separator);
    let basic = &basic[1..];
    if !is_basic_local(basic) {
        return Err(RRuleRejection::syntax(
            "DTSTART must use UTC with Z or a local date-time with an explicit TZID.",
        ));
    }
    let time_zone = canonicalize_time_zone(zone_text).map_err(|_| RRuleRejection {
        reason: Rejection::TimeZone,
        detail: "TZID must be UTC or a valid IANA Area/Location name.".to_owned(),
    })?;
    let start = basic_time("DTSTART", basic)?;
    Ok((time_zone, start))
}

fn is_basic_utc(value: &str) -> bool {
    value.len() == 16 && value.as_bytes()[15] == b'Z' && is_basic_time_body(&value[..15])
}

fn is_basic_local(value: &str) -> bool {
    value.len() == 15 && is_basic_time_body(value)
}

fn is_basic_time_body(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 15 {
        return false;
    }
    bytes[8] == b'T'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 8 || byte.is_ascii_digit())
}

fn basic_time(field: &str, text: &str) -> Result<NaiveDateTime, RRuleRejection> {
    let message =
        format!("{field} must be a real calendar date and time in years 0100 through 9999.");
    let number =
        |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse::<i64>().ok() };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number(0..4),
        number(4..6),
        number(6..8),
        number(9..11),
        number(11..13),
        number(13..15),
    ) else {
        return Err(RRuleRejection::syntax(message));
    };
    if year < i64::from(MIN_RRULE_YEAR) {
        return Err(RRuleRejection::syntax(message));
    }
    let (Ok(year), Ok(hour), Ok(minute), Ok(second)) = (
        i32::try_from(year),
        u32::try_from(hour),
        u32::try_from(minute),
        u32::try_from(second),
    ) else {
        return Err(RRuleRejection::syntax(message));
    };
    let (Ok(month), Ok(day)) = (u32::try_from(month), u32::try_from(day)) else {
        return Err(RRuleRejection::syntax(message));
    };
    let Some(date) = NaiveDate::from_ymd_opt(year, month, day) else {
        return Err(RRuleRejection::syntax(message));
    };
    date.and_hms_opt(hour, minute, second)
        .ok_or_else(|| RRuleRejection::syntax(message))
}

fn rule_parts(line: &str) -> Result<Vec<(String, String)>, RRuleRejection> {
    let mut parts: Vec<(String, String)> = Vec::new();
    let body = line
        .strip_prefix("RRULE:")
        .ok_or_else(|| RRuleRejection::syntax("RRULE fields must be non-empty and unique."))?;
    for component in body.split(';') {
        let Some(separator) = component.find('=') else {
            return Err(RRuleRejection::syntax(
                "RRULE fields must be non-empty and unique.",
            ));
        };
        let key = &component[..separator];
        let text = &component[separator + 1..];
        if separator == 0 || text.is_empty() || parts.iter().any(|(existing, _)| existing == key) {
            return Err(RRuleRejection::syntax(
                "RRULE fields must be non-empty and unique.",
            ));
        }
        if !SUPPORTED_PARTS.split(", ").any(|part| part == key) {
            return Err(RRuleRejection::syntax(format!(
                "RRULE supports only {SUPPORTED_PARTS}."
            )));
        }
        parts.push((key.to_owned(), text.to_owned()));
    }
    Ok(parts)
}

fn part<'a>(parts: &'a [(String, String)], key: &str) -> Option<&'a str> {
    parts
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn frequency_of(text: Option<&str>) -> Result<Frequency, RRuleRejection> {
    let Some(text) = text else {
        return Err(RRuleRejection::syntax("RRULE must contain FREQ."));
    };
    if text == "SECONDLY" {
        return Err(RRuleRejection::density(
            "FREQ=SECONDLY is not supported; occurrences must be at least 60 seconds apart.",
        ));
    }
    match text {
        "MINUTELY" => Ok(Frequency::Minutely),
        "HOURLY" => Ok(Frequency::Hourly),
        "DAILY" => Ok(Frequency::Daily),
        "WEEKLY" => Ok(Frequency::Weekly),
        "MONTHLY" => Ok(Frequency::Monthly),
        "YEARLY" => Ok(Frequency::Yearly),
        _ => Err(RRuleRejection::syntax(
            "FREQ must be MINUTELY, HOURLY, DAILY, WEEKLY, MONTHLY, or YEARLY.",
        )),
    }
}

fn positive_value(
    text: Option<&str>,
    max: i64,
    message: &str,
) -> Result<Option<i64>, RRuleRejection> {
    let Some(text) = text else {
        return Ok(None);
    };
    let parsed = if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse::<i64>().ok()
    } else {
        None
    };
    match parsed {
        Some(value) if value >= 1 && value <= max => Ok(Some(value)),
        _ => Err(RRuleRejection::syntax(message)),
    }
}

fn until_of(text: Option<&str>) -> Result<Option<i64>, RRuleRejection> {
    let Some(text) = text else {
        return Ok(None);
    };
    if !is_basic_utc(text) {
        return Err(RRuleRejection::syntax(
            "UNTIL must be an absolute UTC date-time ending in Z.",
        ));
    }
    let naive = basic_time("UNTIL", &text[..15])?;
    Ok(Some(instant::naive_to_instant(naive)))
}

fn week_start_of(text: Option<&str>) -> Result<u8, RRuleRejection> {
    let text = text.unwrap_or("MO");
    WEEKDAYS
        .iter()
        .position(|weekday| *weekday == text)
        .map(|index| u8::try_from(index).unwrap_or(0))
        .ok_or_else(|| RRuleRejection::syntax("WKST must be MO, TU, WE, TH, FR, SA, or SU."))
}

fn list_values(key: &str, text: &str, range: ListRange) -> Result<Vec<i64>, RRuleRejection> {
    let signed = range.min < 0;
    let mut values = Vec::new();
    for item in text.split(',') {
        let allowed_characters = if signed {
            item.strip_prefix(['+', '-']).is_some_and(|rest| {
                !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
            }) || (!item.is_empty() && item.bytes().all(|byte| byte.is_ascii_digit()))
        } else {
            !item.is_empty() && item.bytes().all(|byte| byte.is_ascii_digit())
        };
        let parsed = allowed_characters
            .then(|| item.parse::<i64>().ok())
            .flatten();
        let (Some(value), true) = (parsed, allowed_characters) else {
            return Err(RRuleRejection::syntax(list_message(key, range, signed)));
        };
        if value < range.min || value > range.max || (signed && value == 0) {
            return Err(RRuleRejection::syntax(list_message(key, range, signed)));
        }
        values.push(value);
    }
    let mut unique = values.clone();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() != values.len() {
        return Err(RRuleRejection::syntax(format!(
            "{key} values must be unique."
        )));
    }
    Ok(values)
}

fn list_message(key: &str, range: ListRange, signed: bool) -> String {
    format!(
        "{key} values must be integers from {} to {}{}.",
        range.min,
        range.max,
        if signed { ", excluding 0" } else { "" }
    )
}

fn by_day_of(text: Option<&str>) -> Result<Option<ByDaySelectors>, RRuleRejection> {
    let Some(text) = text else {
        return Ok(None);
    };
    let mut selectors = Vec::new();
    let mut seen = Vec::new();
    let mut ordinals = 0usize;
    for selector in text.split(',') {
        let Some((ordinal, weekday)) = parse_weekday_selector(selector) else {
            return Err(RRuleRejection::syntax(
                "BYDAY contains an invalid weekday selector.",
            ));
        };
        let key = format!("{}", ordinal.unwrap_or(0)) + &selector[selector.len() - 2..];
        if seen.contains(&key) {
            return Err(RRuleRejection::syntax("BYDAY values must be unique."));
        }
        if ordinal.is_some() {
            ordinals += 1;
        }
        seen.push(key);
        selectors.push((ordinal, weekday));
    }
    Ok(Some((
        selectors,
        ByDayCounts {
            entries: text.split(',').count(),
            ordinals,
        },
    )))
}

fn parse_weekday_selector(selector: &str) -> Option<(Option<i32>, u8)> {
    let (ordinal_text, weekday_text) = selector.split_at(selector.len().checked_sub(2)?);
    let weekday = WEEKDAYS
        .iter()
        .position(|candidate| *candidate == weekday_text)?;
    let ordinal = if ordinal_text.is_empty() {
        None
    } else {
        let value = ordinal_text.parse::<i32>().ok()?;
        if value == 0 || value.abs() > 53 {
            return None;
        }
        Some(value)
    };
    Some((ordinal, u8::try_from(weekday).ok()?))
}

fn rule_values(parts: &[(String, String)]) -> Result<RuleValues, RRuleRejection> {
    let frequency = frequency_of(part(parts, "FREQ"))?;
    let interval = positive_value(
        part(parts, "INTERVAL"),
        9_007_199_254_740_991,
        "INTERVAL must be a positive safe integer.",
    )?
    .unwrap_or(1);
    let count = positive_value(
        part(parts, "COUNT"),
        i64::from(MAX_RRULE_COUNT),
        &format!(
            "COUNT must be an integer from 1 to {MAX_RRULE_COUNT}; use UNTIL for a longer finite recurrence."
        ),
    )?;
    let until = until_of(part(parts, "UNTIL"))?;
    let week_start = week_start_of(part(parts, "WKST"))?;
    let mut lists = Lists::default();
    for (key, range) in LIST_RANGES {
        if let Some(text) = part(parts, key) {
            let values = list_values(key, text, range)?;
            match key {
                "BYSECOND" => lists.by_second = values,
                "BYMINUTE" => lists.by_minute = values,
                "BYHOUR" => lists.by_hour = values,
                "BYMONTHDAY" => lists.by_monthday = values,
                "BYYEARDAY" => lists.by_yearday = values,
                "BYWEEKNO" => lists.by_weekno = values,
                "BYMONTH" => lists.by_month = values,
                "BYSETPOS" => lists.by_set_pos = values,
                _ => {}
            }
        }
    }
    let by_day = by_day_of(part(parts, "BYDAY"))?;
    Ok(RuleValues {
        frequency,
        interval,
        count: count.map(|value| u32::try_from(value).unwrap_or(MAX_RRULE_COUNT)),
        until,
        week_start,
        lists,
        by_day: by_day.as_ref().map(|(selectors, _)| selectors.clone()),
        by_day_counts: by_day.map(|(_, counts)| counts),
    })
}

fn check_combination(values: &RuleValues) -> Result<(), RRuleRejection> {
    let frequency = values.frequency;
    let lists = &values.lists;
    let ordinals = values.by_day_counts.map_or(0, |counts| counts.ordinals);
    if values.count.is_some() && values.until.is_some() {
        return Err(RRuleRejection::syntax(
            "RRULE must not contain both COUNT and UNTIL.",
        ));
    }
    if lists.by_second.len() > 1 {
        return Err(RRuleRejection::density(
            "BYSECOND must contain one value; occurrences must be at least 60 seconds apart.",
        ));
    }
    if matches!(frequency, Frequency::Minutely | Frequency::Hourly)
        && (!lists.is_empty() || values.by_day.is_some())
    {
        return Err(RRuleRejection::syntax(format!(
            "FREQ={} does not support BY rule parts; use FREQ=DAILY or FREQ=WEEKLY with BYHOUR and BYMINUTE.",
            frequency.as_str()
        )));
    }
    for key in ["BYWEEKNO", "BYYEARDAY"] {
        if lists.get(key).is_some_and(|values| !values.is_empty()) && frequency != Frequency::Yearly
        {
            return Err(RRuleRejection::syntax(format!(
                "{key} requires FREQ=YEARLY."
            )));
        }
    }
    if !lists.by_monthday.is_empty() && !matches!(frequency, Frequency::Monthly | Frequency::Yearly)
    {
        return Err(RRuleRejection::syntax(
            "BYMONTHDAY requires FREQ=MONTHLY or FREQ=YEARLY.",
        ));
    }
    if ordinals > 0 && !matches!(frequency, Frequency::Monthly | Frequency::Yearly) {
        return Err(RRuleRejection::syntax(
            "BYDAY ordinals require FREQ=MONTHLY or FREQ=YEARLY.",
        ));
    }
    if ordinals > 0 && !lists.by_weekno.is_empty() {
        return Err(RRuleRejection::syntax(
            "BYDAY ordinals cannot be combined with BYWEEKNO.",
        ));
    }
    let other_by_part = !lists.by_second.is_empty()
        || !lists.by_minute.is_empty()
        || !lists.by_hour.is_empty()
        || !lists.by_monthday.is_empty()
        || !lists.by_yearday.is_empty()
        || !lists.by_weekno.is_empty()
        || !lists.by_month.is_empty();
    if !lists.by_set_pos.is_empty() && !other_by_part && values.by_day.is_none() {
        return Err(RRuleRejection::syntax(
            "BYSETPOS requires another BY rule part.",
        ));
    }
    Ok(())
}

fn by_day_days(by_day: Option<&ByDayCounts>, per_weekday: i64) -> i64 {
    match by_day {
        None => i64::MAX,
        Some(counts) => {
            let ordinals = i64::try_from(counts.ordinals).unwrap_or(0);
            let entries = i64::try_from(counts.entries).unwrap_or(0);
            ordinals + per_weekday * (entries - ordinals)
        }
    }
}

fn period_days(values: &RuleValues) -> i64 {
    let lists = &values.lists;
    let size = |key: &str| -> i64 {
        match lists.get(key) {
            Some(values) if !values.is_empty() => i64::try_from(values.len()).unwrap_or(i64::MAX),
            _ => i64::MAX,
        }
    };
    match values.frequency {
        Frequency::Minutely | Frequency::Hourly | Frequency::Daily => 1,
        Frequency::Weekly => 7.min(by_day_days(values.by_day_counts.as_ref(), 1)),
        Frequency::Monthly => 31
            .min(size("BYMONTHDAY"))
            .min(by_day_days(values.by_day_counts.as_ref(), 5)),
        Frequency::Yearly => {
            let months = i64::try_from(lists.by_month.len()).unwrap_or(i64::MAX);
            let weekdays = by_day_days(values.by_day_counts.as_ref(), 5);
            if lists.by_month.is_empty() {
                366.min(size("BYYEARDAY"))
                    .min(size("BYMONTHDAY").saturating_mul(12))
                    .min(size("BYWEEKNO").saturating_mul(9))
                    .min(by_day_days(values.by_day_counts.as_ref(), 53))
            } else {
                31_i64
                    .saturating_mul(months)
                    .min(size("BYYEARDAY"))
                    .min(months.saturating_mul(size("BYMONTHDAY")))
                    .min(size("BYWEEKNO").saturating_mul(9))
                    .min(months.saturating_mul(weekdays))
            }
        }
    }
}

fn check_cost(
    values: &RuleValues,
    reject_ineffective_set_positions: bool,
) -> Result<(), RRuleRejection> {
    let times = ["BYHOUR", "BYMINUTE", "BYSECOND"]
        .into_iter()
        .try_fold(1i64, |product, key| match values.lists.get(key) {
            Some(list) if !list.is_empty() => i64::try_from(list.len())
                .ok()
                .and_then(|length| product.checked_mul(length)),
            _ => Some(product),
        });
    let candidates = period_days(values).saturating_mul(times.unwrap_or(i64::MAX));
    if candidates > MAX_PERIOD_CANDIDATES {
        return Err(RRuleRejection::density(format!(
            "One FREQ period of this RRULE can contain up to {candidates} occurrences; the limit is {MAX_PERIOD_CANDIDATES}."
        )));
    }
    let positions = &values.lists.by_set_pos;
    if reject_ineffective_set_positions && candidates == 1 && !positions.is_empty() {
        return Err(RRuleRejection::syntax(format!(
            "BYSETPOS has no effect because one FREQ={} period of this RRULE contains at most 1 occurrence. \
             BYSETPOS selects among the occurrences of one period; for example, \
             FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1 selects the last weekday of each month.",
            values.frequency.as_str()
        )));
    }
    if positions.len() > MAX_SET_POSITIONS {
        return Err(RRuleRejection::syntax(format!(
            "BYSETPOS must contain at most {MAX_SET_POSITIONS} values."
        )));
    }
    if positions.iter().any(|position| position.abs() > candidates) {
        return Err(RRuleRejection::syntax(format!(
            "BYSETPOS values must be from 1 to {candidates} or from -{candidates} to -1; \
             one FREQ period of this RRULE contains at most {candidates} occurrences."
        )));
    }
    Ok(())
}

fn apply_start_defaults(values: &RuleValues, start: NaiveDateTime) -> Vec<(String, String)> {
    let mut parts: Vec<(String, String)> = Vec::new();
    let frequency = values.frequency;
    let lists = &values.lists;
    let mut push = |key: &str, text: String| parts.push((key.to_owned(), text));
    if !matches!(frequency, Frequency::Minutely | Frequency::Hourly) {
        if lists.by_hour.is_empty() {
            push("BYHOUR", start.hour().to_string());
        }
        if lists.by_minute.is_empty() {
            push("BYMINUTE", start.minute().to_string());
        }
        if lists.by_second.is_empty() {
            push("BYSECOND", start.second().to_string());
        }
        let has_date_part = values.by_day.is_some()
            || !lists.by_monthday.is_empty()
            || !lists.by_yearday.is_empty()
            || !lists.by_weekno.is_empty();
        if !has_date_part {
            match frequency {
                Frequency::Weekly => push(
                    "BYDAY",
                    WEEKDAYS[start.weekday().num_days_from_monday() as usize].to_owned(),
                ),
                Frequency::Monthly | Frequency::Yearly => {
                    push("BYMONTHDAY", start.day().to_string());
                    if frequency == Frequency::Yearly && lists.by_month.is_empty() {
                        push("BYMONTH", start.month().to_string());
                    }
                }
                _ => {}
            }
        }
    }
    // Keep the original parts after the derived defaults so an explicit value
    // wins (the derived list only fills gaps).
    let mut merged: Vec<(String, String)> = Vec::new();
    for (key, text) in &parts {
        merged.push((key.clone(), text.clone()));
    }
    for (key, text) in values_to_parts(values) {
        if let Some(existing) = merged.iter_mut().find(|(name, _)| *name == key) {
            existing.1 = text;
        } else {
            merged.push((key, text));
        }
    }
    merged
}

fn values_to_parts(values: &RuleValues) -> Vec<(String, String)> {
    let lists = &values.lists;
    let mut parts = vec![("FREQ".to_owned(), values.frequency.as_str().to_owned())];
    parts.push(("INTERVAL".to_owned(), values.interval.to_string()));
    if let Some(count) = values.count {
        parts.push(("COUNT".to_owned(), count.to_string()));
    }
    if let Some(until) = values.until
        && let Some(text) = instant::format_four_digit_year_instant(until)
    {
        parts.push((
            "UNTIL".to_owned(),
            text.replace(['-', ':'], "").replace(".000", ""),
        ));
    }
    parts.push((
        "WKST".to_owned(),
        WEEKDAYS[usize::from(values.week_start)].to_owned(),
    ));
    for (key, list) in [
        ("BYSECOND", &lists.by_second),
        ("BYMINUTE", &lists.by_minute),
        ("BYHOUR", &lists.by_hour),
        ("BYMONTHDAY", &lists.by_monthday),
        ("BYYEARDAY", &lists.by_yearday),
        ("BYWEEKNO", &lists.by_weekno),
        ("BYMONTH", &lists.by_month),
        ("BYSETPOS", &lists.by_set_pos),
    ] {
        if !list.is_empty() {
            parts.push((
                key.to_owned(),
                list.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ));
        }
    }
    if let Some(selectors) = &values.by_day {
        let text = selectors
            .iter()
            .map(|(ordinal, weekday)| {
                format!(
                    "{}{}",
                    ordinal.map(|value| value.to_string()).unwrap_or_default(),
                    WEEKDAYS[usize::from(*weekday)]
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        parts.push(("BYDAY".to_owned(), text));
    }
    parts
}

fn floor_step(origin: i64, value: i64, step: i64) -> i64 {
    if step <= 0 {
        return origin;
    }
    let difference = i128::from(value) - i128::from(origin);
    let periods = difference.div_euclid(i128::from(step));
    let result = i128::from(origin) + periods * i128::from(step);
    i64::try_from(result).unwrap_or(origin)
}

fn week_start_day(epoch_day: i64, week_start: u8) -> i64 {
    // Epoch day 0 is a Thursday; weekday index 0 is Monday.
    let weekday = (epoch_day + 3).rem_euclid(7);
    epoch_day - (weekday - i64::from(week_start)).rem_euclid(7)
}

fn month_index(instant: i64) -> Option<i64> {
    let naive = instant::instant_to_naive(instant)?;
    Some(i64::from(naive.year()) * 12 + i64::from(naive.month0()))
}

fn month_start(month: i64) -> Option<NaiveDateTime> {
    let year = i32::try_from(month.div_euclid(12)).ok()?;
    let month_number = u32::try_from(month.rem_euclid(12) + 1).ok()?;
    NaiveDate::from_ymd_opt(year, month_number, 1)?.and_hms_opt(0, 0, 0)
}

fn year_of(instant: i64) -> Option<i32> {
    Some(instant::instant_to_naive(instant)?.year())
}

fn days_in_month(date: NaiveDate) -> u32 {
    let (next_year, next_month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    match NaiveDate::from_ymd_opt(next_year, next_month, 1) {
        Some(first_of_next) => u32::try_from(
            (first_of_next - NaiveDate::from_ymd_opt(date.year(), date.month(), 1).expect("first"))
                .num_days(),
        )
        .unwrap_or(31),
        None => 31,
    }
}

fn days_in_year(date: NaiveDate) -> u32 {
    if (date.year() % 4 == 0 && date.year() % 100 != 0) || date.year() % 400 == 0 {
        366
    } else {
        365
    }
}

fn ordinal_matches(position: i64, length: i64, ordinal: i32) -> bool {
    // An ordinal BYDAY selects the nth occurrence of that weekday inside the
    // month or year, not the nth day of it.
    let ordinal = i64::from(ordinal);
    let forward = (position - 1).div_euclid(7) + 1;
    let backward = (length - position).div_euclid(7) + 1;
    if ordinal > 0 {
        forward == ordinal
    } else {
        backward == -ordinal
    }
}

fn matches_month_day(date: NaiveDate, values: &[i64]) -> bool {
    let day = i64::from(date.day());
    let length = i64::from(days_in_month(date));
    values.iter().any(|value| {
        if *value > 0 {
            day == *value
        } else {
            day == length + value + 1
        }
    })
}

fn matches_year_day(date: NaiveDate, values: &[i64]) -> bool {
    let day = i64::from(date.ordinal());
    let length = i64::from(days_in_year(date));
    values.iter().any(|value| {
        if *value > 0 {
            day == *value
        } else {
            day == length + value + 1
        }
    })
}

/// The `WKST`-based week number of a date within its week-numbering year, and
/// the number of weeks in that year.
fn week_bounds(date: NaiveDate, week_start: u8) -> (i64, i64) {
    let weekday = i64::from(date.weekday().num_days_from_monday());
    let offset = (weekday - i64::from(week_start)).rem_euclid(7);
    let week_begin = date - chrono::TimeDelta::days(offset);
    let begin_year = week_begin.year();
    let next_year_begin = NaiveDate::from_ymd_opt(begin_year + 1, 1, 1).unwrap_or(week_begin);
    let next_weekday = i64::from(next_year_begin.weekday().num_days_from_monday());
    let next_offset = (next_weekday - i64::from(week_start)).rem_euclid(7);
    let next_week_begin = next_year_begin - chrono::TimeDelta::days(next_offset);
    let weeks = (next_week_begin - week_begin).num_days() / 7;
    let week = (week_begin - NaiveDate::from_ymd_opt(begin_year, 1, 1).unwrap_or(week_begin))
        .num_days()
        / 7
        + 1;
    (week, weeks)
}

fn matches_week_number(date: NaiveDate, values: &[i64], week_start: u8) -> bool {
    let (week, total) = week_bounds(date, week_start);
    values.iter().any(|value| {
        if *value > 0 {
            week == *value
        } else {
            week == total + value + 1
        }
    })
}

mod intent {
    //! Naming shim so formatting failures read as "intent" not "instant".

    use crate::instant::format_four_digit_year_instant;

    pub(super) fn format(epoch: i64) -> Option<String> {
        format_four_digit_year_instant(epoch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(body: &str) -> String {
        format!("DTSTART:20260916T010000Z\nRRULE:{body}")
    }

    fn rule_from(body: &str, start: &str) -> String {
        format!("{start}\nRRULE:{body}")
    }

    fn parsed(value: &str) -> RRule {
        RRule::parse(value, false).expect("valid rule")
    }

    fn normalized(value: &str) -> String {
        parsed(value).expression().to_owned()
    }

    fn first(value: &str, at: i64) -> Option<String> {
        parsed(value).next(at)
    }

    fn now() -> i64 {
        instant::four_digit_year_epoch("2026-09-16T00:00:00.000Z").expect("now")
    }

    fn rejected(value: &str) -> (Rejection, String) {
        let rejection = RRule::parse(value, false).expect_err("rejected");
        (rejection.reason, rejection.detail)
    }

    #[test]
    fn keeps_the_trimmed_lines_and_zone_as_written() {
        assert_eq!(
            normalized(" DTSTART:20260916T010000Z\r\n\n RRULE:FREQ=DAILY \n"),
            "DTSTART:20260916T010000Z\nRRULE:FREQ=DAILY"
        );
        let eastern = rule_from("FREQ=DAILY", "DTSTART;TZID=US/Eastern:20260916T010000");
        assert_eq!(normalized(&eastern), eastern);
        assert_eq!(
            first(&eastern, now()).as_deref(),
            Some("2026-09-16T05:00:00.000Z")
        );
        assert_eq!(parsed(&eastern).time_zone(), "America/New_York");
    }

    #[test]
    fn accepts_the_bounds_of_each_numeric_part() {
        for rrule in [
            rule("FREQ=DAILY;COUNT=1000"),
            rule("FREQ=DAILY;UNTIL=99991231T235959Z"),
            rule_from("FREQ=DAILY", "DTSTART:01000101T000000Z"),
            rule("FREQ=DAILY;INTERVAL=9007199254740991"),
            rule(
                "FREQ=YEARLY;BYMONTH=1,12;BYMONTHDAY=-31,31;BYHOUR=0,23;BYMINUTE=0,59;BYSECOND=59",
            ),
            rule("FREQ=YEARLY;BYYEARDAY=-366,366;BYWEEKNO=-53,53;BYDAY=MO"),
            rule("FREQ=YEARLY;BYDAY=MO,TU,WE,TH,FR,SA,SU;BYSETPOS=-366,366"),
        ] {
            assert_eq!(normalized(&rrule), rrule);
        }
        assert_eq!(
            first(&rule("FREQ=YEARLY;BYDAY=53MO"), now()).as_deref(),
            Some("2029-12-31T01:00:00.000Z")
        );
        assert_eq!(
            first(&rule("FREQ=MONTHLY;BYMONTHDAY=+5"), now()).as_deref(),
            Some("2026-10-05T01:00:00.000Z")
        );
        assert_eq!(
            first(&rule("FREQ=MONTHLY;BYMONTHDAY=05"), now()).as_deref(),
            Some("2026-10-05T01:00:00.000Z")
        );
    }

    #[test]
    fn rejects_malformed_rules_with_the_oracle_texts() {
        let lines = "rrule must contain one DTSTART line followed by one RRULE line.";
        for value in [
            String::new(),
            "RRULE:FREQ=DAILY".to_owned(),
            "RRULE:FREQ=DAILY\nDTSTART:20260916T010000Z".to_owned(),
            "DTSTART:20260916T010000Z\nEXDATE:20260917T010000Z".to_owned(),
            format!("{}\n{}", rule("FREQ=DAILY"), rule("FREQ=DAILY")),
        ] {
            assert_eq!(rejected(&value).1, lines, "{value}");
        }
        let dtstart_form =
            "DTSTART must use UTC with Z or a local date-time with an explicit TZID.";
        assert_eq!(
            rejected(&rule_from("FREQ=DAILY", "DTSTART:20260916T010000")).1,
            dtstart_form
        );
        assert_eq!(
            rejected("DTSTART;VALUE=DATE:20260916\nRRULE:FREQ=DAILY").1,
            dtstart_form
        );
        let dtstart_date =
            "DTSTART must be a real calendar date and time in years 0100 through 9999.";
        assert_eq!(
            rejected(&rule_from("FREQ=DAILY", "DTSTART:00991231T000000Z")).1,
            dtstart_date
        );
        assert_eq!(
            rejected(&rule_from("FREQ=DAILY", "DTSTART:20260230T010000Z")).1,
            dtstart_date
        );
        assert_eq!(
            rejected(&rule_from("FREQ=DAILY", "DTSTART;TZID=UTC:20260916T240000")).1,
            dtstart_date
        );
        let spring_gap = "DTSTART;TZID=America/New_York:20260308T023000";
        assert_eq!(
            rejected(&rule_from("FREQ=DAILY", spring_gap)).1,
            "DTSTART must be a real local date and time in its time zone."
        );
        assert_eq!(
            rejected(&rule_from("FREQ=DAILY;COUNT=1", spring_gap)).1,
            "DTSTART must be a real local date and time in its time zone."
        );
        let fields = "RRULE fields must be non-empty and unique.";
        for body in [
            "NOT_A_RULE",
            "=DAILY",
            "FREQ=",
            "FREQ=DAILY;",
            "FREQ=DAILY;FREQ=WEEKLY",
        ] {
            assert_eq!(rejected(&rule(body)).1, fields, "{body}");
        }
        let supported = format!("RRULE supports only {SUPPORTED_PARTS}.");
        assert_eq!(rejected(&rule("freq=daily")).1, supported);
        assert_eq!(rejected(&rule("FREQ=DAILY;BYEASTER=0")).1, supported);
        assert_eq!(rejected(&rule("INTERVAL=2")).1, "RRULE must contain FREQ.");
        assert_eq!(
            rejected(&rule("FREQ=NOTREAL")).1,
            "FREQ must be MINUTELY, HOURLY, DAILY, WEEKLY, MONTHLY, or YEARLY."
        );
        assert_eq!(
            rejected(&rule("FREQ=constructor")).1,
            "FREQ must be MINUTELY, HOURLY, DAILY, WEEKLY, MONTHLY, or YEARLY."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;INTERVAL=0")).1,
            "INTERVAL must be a positive safe integer."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;INTERVAL=-1")).1,
            "INTERVAL must be a positive safe integer."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;INTERVAL=9007199254740992")).1,
            "INTERVAL must be a positive safe integer."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;COUNT=0")).1,
            "COUNT must be an integer from 1 to 1000; use UNTIL for a longer finite recurrence."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;COUNT=1001")).1,
            "COUNT must be an integer from 1 to 1000; use UNTIL for a longer finite recurrence."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;UNTIL=20260917T010000")).1,
            "UNTIL must be an absolute UTC date-time ending in Z."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;UNTIL=20260230T010000Z")).1,
            "UNTIL must be a real calendar date and time in years 0100 through 9999."
        );
        assert_eq!(
            rejected(&rule("FREQ=WEEKLY;WKST=XX")).1,
            "WKST must be MO, TU, WE, TH, FR, SA, or SU."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;BYSECOND=-1")).1,
            "BYSECOND values must be integers from 0 to 59."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;BYMINUTE=60")).1,
            "BYMINUTE values must be integers from 0 to 59."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;BYHOUR=9,")).1,
            "BYHOUR values must be integers from 0 to 23."
        );
        assert_eq!(
            rejected(&rule("FREQ=MONTHLY;BYMONTHDAY=0")).1,
            "BYMONTHDAY values must be integers from -31 to 31, excluding 0."
        );
        assert_eq!(
            rejected(&rule("FREQ=YEARLY;BYYEARDAY=367")).1,
            "BYYEARDAY values must be integers from -366 to 366, excluding 0."
        );
        assert_eq!(
            rejected(&rule("FREQ=YEARLY;BYWEEKNO=+54")).1,
            "BYWEEKNO values must be integers from -53 to 53, excluding 0."
        );
        assert_eq!(
            rejected(&rule("FREQ=YEARLY;BYMONTH=13")).1,
            "BYMONTH values must be integers from 1 to 12."
        );
        assert_eq!(
            rejected(&rule("FREQ=MONTHLY;BYDAY=MO;BYSETPOS=0")).1,
            "BYSETPOS values must be integers from -366 to 366, excluding 0."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;BYHOUR=12,12")).1,
            "BYHOUR values must be unique."
        );
        assert_eq!(
            rejected(&rule("FREQ=MONTHLY;BYMONTHDAY=1,+1")).1,
            "BYMONTHDAY values must be unique."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;BYDAY=XX")).1,
            "BYDAY contains an invalid weekday selector."
        );
        assert_eq!(
            rejected(&rule("FREQ=MONTHLY;BYDAY=0MO")).1,
            "BYDAY contains an invalid weekday selector."
        );
        assert_eq!(
            rejected(&rule("FREQ=YEARLY;BYDAY=54MO")).1,
            "BYDAY contains an invalid weekday selector."
        );
        assert_eq!(
            rejected(&rule("FREQ=MONTHLY;BYDAY=2TU,+2TU")).1,
            "BYDAY values must be unique."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;COUNT=2;UNTIL=20261001T000000Z")).1,
            "RRULE must not contain both COUNT and UNTIL."
        );
        assert_eq!(
            rejected(&rule("FREQ=MINUTELY;BYSECOND=0")).1,
            "FREQ=MINUTELY does not support BY rule parts; use FREQ=DAILY or FREQ=WEEKLY with BYHOUR and BYMINUTE."
        );
        assert_eq!(
            rejected(&rule("FREQ=HOURLY;BYDAY=MO")).1,
            "FREQ=HOURLY does not support BY rule parts; use FREQ=DAILY or FREQ=WEEKLY with BYHOUR and BYMINUTE."
        );
        assert_eq!(
            rejected(&rule("FREQ=MONTHLY;BYWEEKNO=1")).1,
            "BYWEEKNO requires FREQ=YEARLY."
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;BYYEARDAY=1")).1,
            "BYYEARDAY requires FREQ=YEARLY."
        );
        assert_eq!(
            rejected(&rule("FREQ=WEEKLY;BYMONTHDAY=1")).1,
            "BYMONTHDAY requires FREQ=MONTHLY or FREQ=YEARLY."
        );
        assert_eq!(
            rejected(&rule("FREQ=WEEKLY;BYDAY=1MO")).1,
            "BYDAY ordinals require FREQ=MONTHLY or FREQ=YEARLY."
        );
        assert_eq!(
            rejected(&rule("FREQ=YEARLY;BYWEEKNO=1;BYDAY=1MO")).1,
            "BYDAY ordinals cannot be combined with BYWEEKNO."
        );
        assert_eq!(
            rejected(&rule("FREQ=MONTHLY;BYSETPOS=1")).1,
            "BYSETPOS requires another BY rule part."
        );
        let positions: Vec<String> = (1..=32).map(|value| value.to_string()).collect();
        assert_eq!(
            rejected(&rule(&format!(
                "FREQ=YEARLY;BYDAY=MO;BYSETPOS={}",
                positions.join(",")
            )))
            .1,
            "BYSETPOS must contain at most 31 values."
        );
    }

    #[test]
    fn rejects_dense_rules_with_the_oracle_texts() {
        assert_eq!(
            rejected(&rule("FREQ=SECONDLY;INTERVAL=300")),
            (
                Rejection::Density,
                "FREQ=SECONDLY is not supported; occurrences must be at least 60 seconds apart."
                    .to_owned()
            )
        );
        assert_eq!(
            rejected(&rule("FREQ=DAILY;BYSECOND=0,30")).1,
            "BYSECOND must contain one value; occurrences must be at least 60 seconds apart."
        );
        let every_minute = format!(
            "BYHOUR={};BYMINUTE={}",
            (0..24)
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(","),
            (0..60)
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(
            rejected(&rule(&format!(
                "FREQ=MONTHLY;BYMONTHDAY=1,2,3,4,5,6,7,8;{every_minute}"
            )))
            .1,
            "One FREQ period of this RRULE can contain up to 11520 occurrences; the limit is 10080."
        );
        assert_eq!(
            rejected(&rule(&format!(
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR,SA,SU;{every_minute}"
            )))
            .1,
            "One FREQ period of this RRULE can contain up to 44640 occurrences; the limit is 10080."
        );
    }

    #[test]
    fn rejects_unknown_zones_with_the_shared_text() {
        for start in [
            "DTSTART;TZID=Not/A_Zone:20260916T010000",
            "DTSTART;TZID=EST:20260916T010000",
        ] {
            assert_eq!(
                rejected(&rule_from("FREQ=DAILY", start)),
                (
                    Rejection::TimeZone,
                    "TZID must be UTC or a valid IANA Area/Location name.".to_owned()
                ),
                "{start}"
            );
        }
    }

    #[test]
    fn limits_set_positions_by_period_candidates() {
        let cases: [(&str, i64); 15] = [
            ("FREQ=DAILY;BYHOUR=9,17", 2),
            ("FREQ=WEEKLY;BYDAY=MO,WE", 2),
            ("FREQ=MONTHLY;BYDAY=MO", 5),
            ("FREQ=MONTHLY;BYMONTHDAY=1,15;BYDAY=MO", 2),
            ("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29,30", 2),
            ("FREQ=YEARLY;BYWEEKNO=1", 9),
            ("FREQ=YEARLY;BYWEEKNO=1;BYDAY=MO", 9),
            ("FREQ=YEARLY;BYYEARDAY=1,2", 2),
            ("FREQ=YEARLY;BYMONTHDAY=1", 12),
            ("FREQ=YEARLY;BYDAY=MO", 53),
            ("FREQ=YEARLY;BYMONTH=1,2;BYDAY=MO", 10),
            ("FREQ=YEARLY;BYMONTH=1;BYYEARDAY=1", 1),
            ("FREQ=YEARLY;BYMONTH=1;BYWEEKNO=1", 9),
            ("FREQ=YEARLY;BYMONTH=1", 1),
            ("FREQ=YEARLY;BYHOUR=1", 1),
        ];
        for (body, bound) in cases {
            for position in [bound.to_string(), format!("-{bound}")] {
                assert!(
                    RRule::parse(&rule(&format!("{body};BYSETPOS={position}")), false).is_ok(),
                    "{body} BYSETPOS={position}"
                );
            }
            let rejection = rejected(&rule(&format!("{body};BYSETPOS={}", bound + 1)));
            assert_eq!(
                rejection.1,
                format!(
                    "BYSETPOS values must be from 1 to {} or from -{} to -1; \
                     one FREQ period of this RRULE contains at most {} occurrences.",
                    bound, bound, bound
                )
            );
        }
    }

    #[test]
    fn fills_the_parts_a_daily_or_longer_rule_omits_from_dtstart() {
        assert_eq!(
            first(
                &rule_from("FREQ=WEEKLY", "DTSTART:20260916T013000Z"),
                instant::four_digit_year_epoch("2027-03-01T00:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2027-03-03T01:30:00.000Z")
        );
        let weekdays = rule("FREQ=WEEKLY;BYDAY=MO,FR");
        let base = instant::four_digit_year_epoch("2026-09-16T01:00:00.000Z").expect("at");
        assert_eq!(
            first(&weekdays, base).as_deref(),
            Some("2026-09-18T01:00:00.000Z")
        );
        assert_eq!(
            first(
                &weekdays,
                instant::four_digit_year_epoch("2026-09-18T01:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-09-21T01:00:00.000Z")
        );
        let month_end = rule_from("FREQ=MONTHLY", "DTSTART:20260131T010000Z");
        assert_eq!(
            first(&month_end, now()).as_deref(),
            Some("2026-10-31T01:00:00.000Z")
        );
        assert_eq!(
            first(
                &month_end,
                instant::four_digit_year_epoch("2026-01-31T01:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-03-31T01:00:00.000Z")
        );
        assert_eq!(
            first(&rule_from("FREQ=YEARLY", "DTSTART:20240229T010000Z"), now()).as_deref(),
            Some("2028-02-29T01:00:00.000Z")
        );
        assert_eq!(
            first(&rule("FREQ=YEARLY;BYMONTH=1,7"), now()).as_deref(),
            Some("2027-01-16T01:00:00.000Z")
        );
    }

    #[test]
    fn enumerates_the_times_of_one_day_ascending() {
        let start = "DTSTART:20260101T000000Z";
        assert_eq!(
            first(
                &rule_from("FREQ=DAILY;BYHOUR=18,9;BYMINUTE=0;BYSECOND=0", start),
                instant::four_digit_year_epoch("2026-01-01T08:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-01-01T09:00:00.000Z")
        );
        assert_eq!(
            first(
                &rule_from("FREQ=DAILY;BYHOUR=9;BYMINUTE=30,10;BYSECOND=0", start),
                instant::four_digit_year_epoch("2026-01-01T09:05:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-01-01T09:10:00.000Z")
        );
    }

    fn occurrences(rrule: &str, from: &str, limit: usize) -> Vec<String> {
        let mut result = Vec::new();
        let mut cursor = instant::four_digit_year_epoch(from).expect("from");
        while result.len() < limit {
            let Some(next) = parsed(rrule).next(cursor) else {
                break;
            };
            cursor = instant::four_digit_year_epoch(&next).expect("next");
            result.push(next);
        }
        result
    }

    #[test]
    fn aligns_interval_periods_to_dtstart_and_wkst() {
        let start = "DTSTART;TZID=America/New_York:19970805T090000";
        let from_monday = [
            "1997-08-05T13:00:00.000Z",
            "1997-08-10T13:00:00.000Z",
            "1997-08-19T13:00:00.000Z",
            "1997-08-24T13:00:00.000Z",
        ];
        let from_sunday = [
            "1997-08-05T13:00:00.000Z",
            "1997-08-17T13:00:00.000Z",
            "1997-08-19T13:00:00.000Z",
            "1997-08-31T13:00:00.000Z",
        ];
        for (week_start, expected) in [("MO", from_monday), ("SU", from_sunday)] {
            let body = format!("FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,SU;WKST={week_start}");
            assert_eq!(
                occurrences(
                    &rule_from(&format!("{body};COUNT=4"), start),
                    "1997-08-05T12:00:00.000Z",
                    5
                ),
                expected
            );
            assert_eq!(
                occurrences(&rule_from(&body, start), "1997-08-05T12:00:00.000Z", 4),
                expected
            );
        }
        assert_eq!(
            first(
                &rule_from(
                    "FREQ=HOURLY;INTERVAL=5",
                    "DTSTART;TZID=Asia/Singapore:20260916T090000"
                ),
                instant::four_digit_year_epoch("2026-09-17T00:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-09-17T02:00:00.000Z")
        );
        assert_eq!(
            first(
                &rule("FREQ=DAILY;INTERVAL=3"),
                instant::four_digit_year_epoch("2026-10-01T00:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-10-01T01:00:00.000Z")
        );
        let long_cycle = rule("FREQ=YEARLY;INTERVAL=401");
        assert_eq!(
            first(&long_cycle, now()).as_deref(),
            Some("2026-09-16T01:00:00.000Z")
        );
        assert_eq!(
            first(
                &long_cycle,
                instant::four_digit_year_epoch("2026-09-16T01:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2427-09-16T01:00:00.000Z")
        );
    }

    #[test]
    fn ends_after_dtstart_when_the_interval_is_huge() {
        for frequency in ["MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"] {
            let once = rule(&format!("FREQ={frequency};INTERVAL=9007199254740991"));
            assert_eq!(
                first(&once, now()).as_deref(),
                Some("2026-09-16T01:00:00.000Z"),
                "{frequency}"
            );
            assert_eq!(
                first(
                    &once,
                    instant::four_digit_year_epoch("2026-09-16T01:00:00.000Z").expect("at")
                ),
                None,
                "{frequency}"
            );
        }
    }

    #[test]
    fn enumerates_from_the_period_containing_the_reference_time() {
        let minutely = rule_from("FREQ=MINUTELY", "DTSTART:01000101T000000Z");
        assert_eq!(
            first(
                &minutely,
                instant::four_digit_year_epoch("2026-10-09T00:00:30.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-10-09T00:01:00.000Z")
        );
        assert_eq!(
            parsed(&minutely)
                .resolve(
                    "2026-10-09T00:01:00.000Z",
                    instant::four_digit_year_epoch("2026-10-10T00:00:30.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-10-10T00:00:00.000Z".to_owned(),
                next_scheduled_at: Some("2026-10-10T00:01:00.000Z".to_owned()),
            }
        );
        assert_eq!(
            first(&rule_from("FREQ=WEEKLY", "DTSTART:01000101T010000Z"), now()).as_deref(),
            Some("2026-09-18T01:00:00.000Z")
        );
    }

    #[test]
    fn counts_a_sparse_count_rule_from_dtstart() {
        let leap_mondays = rule_from(
            "FREQ=YEARLY;COUNT=1000;BYMONTH=2;BYMONTHDAY=29;BYDAY=MO",
            "DTSTART:01000101T000000Z",
        );
        assert_eq!(
            first(&leap_mondays, now()).as_deref(),
            Some("2044-02-29T00:00:00.000Z")
        );
        assert_eq!(
            parsed(&leap_mondays)
                .resolve(
                    "2044-02-29T00:00:00.000Z",
                    instant::four_digit_year_epoch("2044-03-01T00:00:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2044-02-29T00:00:00.000Z".to_owned(),
                next_scheduled_at: Some("2072-02-29T00:00:00.000Z".to_owned()),
            }
        );
    }

    #[test]
    fn counts_an_overlapping_set_position_once() {
        let expected = [
            "2026-01-07T03:00:00.000Z",
            "2026-01-14T03:00:00.000Z",
            "2026-01-21T03:00:00.000Z",
            "2026-01-28T03:00:00.000Z",
        ];
        let counted = rule_from(
            "FREQ=WEEKLY;BYHOUR=2,3;BYDAY=WE,SA;BYSETPOS=2,-3;COUNT=4",
            "DTSTART:20260107T020000Z",
        );
        assert_eq!(
            occurrences(&counted, "2026-01-07T00:00:00.000Z", 5),
            expected
        );
        assert_eq!(
            parsed(&counted)
                .resolve(
                    expected[0],
                    instant::four_digit_year_epoch("2026-01-21T12:00:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: expected[2].to_owned(),
                next_scheduled_at: Some(expected[3].to_owned()),
            }
        );
    }

    #[test]
    fn ends_at_an_inclusive_absolute_until_instant() {
        let start = "DTSTART;TZID=Asia/Singapore:20260916T090000";
        let until = rule_from("FREQ=DAILY;UNTIL=20260917T010000Z", start);
        assert_eq!(
            first(
                &until,
                instant::four_digit_year_epoch("2026-09-16T01:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-09-17T01:00:00.000Z")
        );
        assert_eq!(
            first(
                &until,
                instant::four_digit_year_epoch("2026-09-17T01:00:00.000Z").expect("at")
            ),
            None
        );
        assert_eq!(
            parsed(&until)
                .resolve(
                    "2026-09-17T01:00:00.000Z",
                    instant::four_digit_year_epoch("2026-09-18T01:00:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-09-17T01:00:00.000Z".to_owned(),
                next_scheduled_at: None,
            }
        );
        assert_eq!(
            first(
                &rule_from("FREQ=DAILY;UNTIL=20260917T005959Z", start),
                instant::four_digit_year_epoch("2026-09-16T01:00:00.000Z").expect("at")
            ),
            None
        );
    }

    #[test]
    fn reports_no_future_occurrence_for_impossible_rules() {
        for rrule in [
            rule("FREQ=MONTHLY;BYMONTH=2;BYMONTHDAY=30"),
            rule_from(
                "FREQ=MONTHLY;BYMONTH=2;BYMONTHDAY=30",
                "DTSTART:01000101T000000Z",
            ),
            rule("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30"),
            rule_from(
                "FREQ=YEARLY;BYMONTH=3;BYDAY=2SU;BYHOUR=2;BYMINUTE=30",
                "DTSTART;TZID=America/New_York:20260307T023000",
            ),
            rule_from(
                "FREQ=YEARLY;COUNT=5;BYMONTH=3;BYDAY=2SU;BYHOUR=2;BYMINUTE=30",
                "DTSTART;TZID=America/New_York:20260307T023000",
            ),
            rule_from("FREQ=DAILY;COUNT=1", "DTSTART:20250916T000100Z"),
        ] {
            assert_eq!(first(&rrule, now()), None, "{rrule}");
        }
    }

    #[test]
    fn resolves_a_repeated_wall_time_to_its_earlier_instant() {
        let fallback = rule_from(
            "FREQ=DAILY",
            "DTSTART;TZID=America/New_York:20261101T013000",
        );
        assert_eq!(
            first(
                &fallback,
                instant::four_digit_year_epoch("2026-11-01T00:00:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-11-01T05:30:00.000Z")
        );
        assert_eq!(
            parsed(&fallback)
                .resolve(
                    "2026-11-01T05:30:00.000Z",
                    instant::four_digit_year_epoch("2026-11-01T06:15:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-11-01T05:30:00.000Z".to_owned(),
                next_scheduled_at: Some("2026-11-02T06:30:00.000Z".to_owned()),
            }
        );
        let quarter_hours = rule_from(
            "FREQ=MINUTELY;INTERVAL=15",
            "DTSTART;TZID=America/New_York:20261101T000000",
        );
        assert_eq!(
            first(
                &quarter_hours,
                instant::four_digit_year_epoch("2026-11-01T06:15:00.000Z").expect("at")
            )
            .as_deref(),
            Some("2026-11-01T07:00:00.000Z")
        );
        for saved in [
            "2026-11-01T05:00:00.000Z",
            "2026-11-01T05:30:00.000Z",
            "2026-11-01T05:45:00.000Z",
        ] {
            assert_eq!(
                parsed(&quarter_hours)
                    .resolve(
                        saved,
                        instant::four_digit_year_epoch("2026-11-01T06:15:00.000Z").expect("at")
                    )
                    .expect("resolve"),
                ResolvedOccurrence {
                    occurrence_at: "2026-11-01T05:45:00.000Z".to_owned(),
                    next_scheduled_at: Some("2026-11-01T07:00:00.000Z".to_owned()),
                }
            );
        }
    }

    #[test]
    fn skips_a_wall_time_inside_a_forward_transition_without_counting_it() {
        let counted = rule_from(
            "FREQ=DAILY;COUNT=3",
            "DTSTART;TZID=America/New_York:20260307T023000",
        );
        let created = first(
            &counted,
            instant::four_digit_year_epoch("2026-03-07T00:00:00.000Z").expect("at"),
        );
        assert_eq!(created.as_deref(), Some("2026-03-07T07:30:00.000Z"));
        assert_eq!(
            parsed(&counted)
                .resolve(
                    created.as_deref().expect("created"),
                    instant::four_digit_year_epoch("2026-03-08T12:00:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-03-07T07:30:00.000Z".to_owned(),
                next_scheduled_at: Some("2026-03-09T06:30:00.000Z".to_owned()),
            }
        );
        assert_eq!(
            parsed(&counted)
                .resolve(
                    created.as_deref().expect("created"),
                    instant::four_digit_year_epoch("2026-03-10T12:00:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-03-10T06:30:00.000Z".to_owned(),
                next_scheduled_at: None,
            }
        );
        assert_eq!(
            first(
                &counted,
                instant::four_digit_year_epoch("2026-03-10T06:30:00.000Z").expect("at")
            ),
            None
        );
    }

    #[test]
    fn recurs_only_through_the_last_four_digit_year_instant() {
        for body in ["FREQ=DAILY", "FREQ=DAILY;COUNT=3"] {
            let last_day = rule_from(body, "DTSTART;TZID=America/Los_Angeles:99991230T200000");
            assert_eq!(
                first(&last_day, now()).as_deref(),
                Some("9999-12-31T04:00:00.000Z"),
                "{body}"
            );
            assert_eq!(
                parsed(&last_day)
                    .resolve(
                        "9999-12-31T04:00:00.000Z",
                        instant::four_digit_year_epoch("9999-12-31T05:00:00.000Z").expect("at")
                    )
                    .expect("resolve"),
                ResolvedOccurrence {
                    occurrence_at: "9999-12-31T04:00:00.000Z".to_owned(),
                    next_scheduled_at: None,
                }
            );
            let beyond = rule_from(body, "DTSTART;TZID=America/Los_Angeles:99991231T200000");
            assert_eq!(first(&beyond, now()), None, "{body}");
        }
        let ahead = rule_from(
            "FREQ=DAILY",
            "DTSTART;TZID=Pacific/Kiritimati:20260916T090000",
        );
        assert_eq!(
            first(
                &ahead,
                instant::four_digit_year_epoch("9999-12-31T12:00:00.000Z").expect("at")
            ),
            None
        );
    }

    #[test]
    fn finds_the_latest_occurrence_across_empty_search_windows() {
        assert_eq!(
            parsed(&rule("FREQ=YEARLY"))
                .resolve(
                    "2026-09-16T01:00:00.000Z",
                    instant::four_digit_year_epoch("2026-12-01T00:00:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-09-16T01:00:00.000Z".to_owned(),
                next_scheduled_at: Some("2027-09-16T01:00:00.000Z".to_owned()),
            }
        );
    }

    #[test]
    fn keeps_a_committed_target_due_when_the_rule_does_not_generate_it() {
        assert_eq!(
            parsed(&rule_from("FREQ=DAILY", "DTSTART:20260916T090000Z"))
                .resolve(
                    "2026-09-16T08:00:00.000Z",
                    instant::four_digit_year_epoch("2026-09-16T08:30:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-09-16T08:00:00.000Z".to_owned(),
                next_scheduled_at: Some("2026-09-16T09:00:00.000Z".to_owned()),
            }
        );
        let later = rule_from("FREQ=DAILY", "DTSTART;TZID=Asia/Singapore:20300916T090000");
        assert_eq!(
            parsed(&later)
                .resolve(
                    "2026-09-16T01:00:00.000Z",
                    instant::four_digit_year_epoch("2026-09-16T01:00:00.000Z").expect("at")
                )
                .expect("resolve"),
            ResolvedOccurrence {
                occurrence_at: "2026-09-16T01:00:00.000Z".to_owned(),
                next_scheduled_at: Some("2030-09-16T01:00:00.000Z".to_owned()),
            }
        );
    }
}
