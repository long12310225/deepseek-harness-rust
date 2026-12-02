//! Four-digit-year UTC instants, IANA zone canonicalization, and local
//! wall-clock resolution.
//!
//! Ports the vocabulary of the pinned oracle's `@deepseek-ai/dsh-util-time`
//! that Schedule depends on: the canonical instant profile, the strict
//! `Area/Location` zone selector, and the "earlier instant on overlap, absent
//! on gap" local resolution. A caller maps the rejection reasons onto its own
//! domain codes; this module never invents a diagnostic.
//!
//! The calendar arithmetic the callers need stays on `chrono`, while zone
//! resolution uses `jiff`'s IANA database, whose rule extrapolation matches the
//! oracle's `Intl`/`Temporal` answers for far-future years.

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};
use jiff::civil;
use jiff::tz::{AmbiguousOffset, TimeZone};

/// Largest epoch-millisecond instant the zone database can express.
const JIFF_MAX_MS: i64 = 253_402_207_200_000;

/// Smallest epoch-millisecond instant the zone database can express.
const JIFF_MIN_MS: i64 = -377_705_023_201_000;

/// Inclusive lower epoch-millisecond bound of a four-digit-year RFC 3339
/// UTC instant (`0001-01-01T00:00:00.000Z`).
pub const MIN_FOUR_DIGIT_YEAR_MS: i64 = -62_135_596_800_000;

/// Inclusive upper epoch-millisecond bound of a four-digit-year RFC 3339
/// UTC instant (`9999-12-31T23:59:59.999Z`).
pub const MAX_FOUR_DIGIT_YEAR_MS: i64 = 253_402_300_799_999;

/// Why one RFC 3339 instant string is unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstantRejection {
    /// The text is not the canonical `YYYY-MM-DDTHH:mm:ss.sssZ` profile.
    NotRfc3339,
    /// A field is outside its calendar range, or the year is zero.
    OutOfRange,
    /// The calendar date does not exist (for example February 30).
    NotACalendarDate,
    /// A numeric offset field is invalid.
    InvalidNumericOffset,
}

/// Why one IANA zone selector is unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeZoneRejection {
    /// The selector is empty.
    Blank,
    /// The selector carries surrounding whitespace.
    Padded,
    /// The selector is neither `UTC` nor an `Area/Location` name.
    NotAreaLocation,
    /// The platform's IANA data does not know the name.
    Unsupported,
    /// The platform answered a name outside the accepted profile.
    NotCanonicalShape,
}

/// Whether an epoch is a safe integer inside the four-digit-year range.
#[must_use]
pub fn is_four_digit_year_instant(epoch: i64) -> bool {
    (MIN_FOUR_DIGIT_YEAR_MS..=MAX_FOUR_DIGIT_YEAR_MS).contains(&epoch)
}

/// Format one epoch as the canonical four-digit-year RFC 3339 UTC instant.
///
/// Returns `None` outside the representable range, so a caller never formats
/// an unrepresentable instant.
#[must_use]
pub fn format_four_digit_year_instant(epoch: i64) -> Option<String> {
    if !is_four_digit_year_instant(epoch) {
        return None;
    }
    let instant: DateTime<Utc> = DateTime::from_timestamp_millis(epoch)?;
    Some(instant.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// Validate one canonical four-digit-year RFC 3339 UTC instant.
///
/// The accepted profile carries exactly three fractional digits and a `Z`, and
/// the text must round-trip, so an otherwise representable but non-canonical
/// spelling is refused.
///
/// # Errors
///
/// Returns the reason the text is not the canonical profile.
pub fn four_digit_year_epoch(value: &str) -> Result<i64, InstantRejection> {
    let bytes = value.as_bytes();
    if bytes.len() != 24 {
        return Err(InstantRejection::NotRfc3339);
    }
    let shape_ok = bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'.'
        && bytes[23] == b'Z';
    if !shape_ok {
        return Err(InstantRejection::NotRfc3339);
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let text = value.get(range)?;
        if !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second), Some(millis)) = (
        digits(0..4),
        digits(5..7),
        digits(8..10),
        digits(11..13),
        digits(14..16),
        digits(17..19),
        digits(20..23),
    ) else {
        return Err(InstantRejection::NotRfc3339);
    };
    if year == 0 || hour > 23 || minute > 59 || second > 59 {
        return Err(InstantRejection::OutOfRange);
    }
    let Some(date) = NaiveDate::from_ymd_opt(i32::try_from(year).unwrap_or(0), month, day) else {
        return Err(InstantRejection::NotACalendarDate);
    };
    let Some(naive) = date.and_hms_milli_opt(hour, minute, second, millis) else {
        return Err(InstantRejection::NotACalendarDate);
    };
    let epoch = naive.and_utc().timestamp_millis();
    if !is_four_digit_year_instant(epoch) {
        return Err(InstantRejection::NotACalendarDate);
    }
    if format_four_digit_year_instant(epoch).as_deref() != Some(value) {
        return Err(InstantRejection::NotACalendarDate);
    }
    Ok(epoch)
}

/// Parse one RFC 3339 instant whose numeric offset is part of the input.
///
/// A bare `Z` and an explicit numeric offset are both accepted; the offset is
/// subtracted from the local wall-clock value. A negative zero offset, an
/// out-of-range offset field, and a non-existent calendar date are refused.
///
/// # Errors
///
/// Returns the reason the text is unusable.
pub fn parse_offset_instant(value: &str) -> Result<i64, InstantRejection> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return Err(InstantRejection::NotRfc3339);
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return Err(InstantRejection::NotRfc3339);
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let text = value.get(range)?;
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(0..4),
        digits(5..7),
        digits(8..10),
        digits(11..13),
        digits(14..16),
        digits(17..19),
    ) else {
        return Err(InstantRejection::NotRfc3339);
    };
    let mut cursor = 19;
    let mut millis = 0u32;
    if bytes.get(cursor) == Some(&b'.') {
        cursor += 1;
        let start = cursor;
        while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
            cursor += 1;
        }
        let fraction = &value[start..cursor];
        if fraction.is_empty() || fraction.len() > 3 {
            return Err(InstantRejection::NotRfc3339);
        }
        let padded = format!("{fraction:0<3}");
        millis = padded.parse().map_err(|_| InstantRejection::NotRfc3339)?;
    }
    if year == 0 || hour > 23 || minute > 59 || second > 59 {
        return Err(InstantRejection::OutOfRange);
    }
    let Some(date) = NaiveDate::from_ymd_opt(i32::try_from(year).unwrap_or(0), month, day) else {
        return Err(InstantRejection::NotACalendarDate);
    };
    let Some(naive) = date.and_hms_milli_opt(hour, minute, second, millis) else {
        return Err(InstantRejection::NotACalendarDate);
    };
    let local_epoch = naive.and_utc().timestamp_millis();
    let zone = &value[cursor..];
    if zone == "Z" {
        return Ok(local_epoch);
    }
    if zone.len() != 6 {
        return Err(InstantRejection::NotRfc3339);
    }
    let sign = zone.as_bytes()[0];
    if sign != b'+' && sign != b'-' {
        return Err(InstantRejection::NotRfc3339);
    }
    if zone.as_bytes()[3] != b':' {
        return Err(InstantRejection::NotRfc3339);
    }
    let (Some(offset_hour), Some(offset_minute)) =
        (digits_from(&zone[1..3]), digits_from(&zone[4..6]))
    else {
        return Err(InstantRejection::NotRfc3339);
    };
    if offset_hour > 23 || offset_minute > 59 {
        return Err(InstantRejection::InvalidNumericOffset);
    }
    if sign == b'-' && offset_hour == 0 && offset_minute == 0 {
        return Err(InstantRejection::InvalidNumericOffset);
    }
    let magnitude = i64::from(offset_hour) * 60 + i64::from(offset_minute);
    let direction = if sign == b'+' { 1 } else { -1 };
    Ok(local_epoch - direction * magnitude * 60_000)
}

fn digits_from(text: &str) -> Option<u32> {
    if text.len() != 2 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// One resolved time zone: `UTC` when `tz` is absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    tz: Option<TimeZone>,
}

impl Zone {
    /// The `UTC` zone.
    #[must_use]
    pub fn utc() -> Self {
        Self { tz: None }
    }

    /// Resolve an already-canonical zone name.
    ///
    /// # Errors
    ///
    /// Returns [`TimeZoneRejection::Unsupported`] when the name is unknown.
    pub fn parse(canonical: &str) -> Result<Self, TimeZoneRejection> {
        if canonical == "UTC" {
            return Ok(Self::utc());
        }
        TimeZone::get(canonical)
            .map(|tz| Self { tz: Some(tz) })
            .map_err(|_| TimeZoneRejection::Unsupported)
    }

    /// The canonical name this zone resolves from.
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.tz {
            None => "UTC",
            Some(tz) => tz.iana_name().unwrap_or("UTC"),
        }
    }

    /// Express an actual instant as a local wall-clock value.
    #[must_use]
    pub fn local_of(&self, instant: i64) -> Option<NaiveDateTime> {
        let offset = self.offset_seconds(instant)?;
        instant_to_naive(instant.saturating_add(offset.saturating_mul(1000)))
    }

    /// The zone offset in seconds at one instant.
    ///
    /// The offset lookup clamps the instant to the database's representable
    /// range; the clamp only shortens the final 26 hours of year 9999, whose
    /// zone offset still comes from the same winter rule.
    #[must_use]
    pub fn offset_seconds(&self, instant: i64) -> Option<i64> {
        match &self.tz {
            None => Some(0),
            Some(tz) => {
                let timestamp =
                    jiff::Timestamp::from_millisecond(instant.clamp(JIFF_MIN_MS, JIFF_MAX_MS))
                        .ok()?;
                Some(i64::from(tz.to_offset(timestamp).seconds()))
            }
        }
    }

    /// Resolve one local wall-clock value to its earlier actual instant.
    ///
    /// Returns `None` inside a forward transition's gap, where the wall time
    /// does not exist. An overlap resolves to the earlier instant, matching the
    /// oracle's `disambiguation: 'earlier'`.
    #[must_use]
    pub fn resolve_local(&self, local: NaiveDateTime) -> Option<i64> {
        let wall = local.and_utc().timestamp_millis();
        let Some(tz) = &self.tz else {
            return Some(wall);
        };
        let civil = civil_from_naive(local)?;
        let offset = match tz.to_ambiguous_zoned(civil).offset() {
            AmbiguousOffset::Gap { .. } => return None,
            AmbiguousOffset::Unambiguous { offset } => offset.seconds(),
            // A fold resolves to the earlier instant, which uses the offset
            // from before the transition.
            AmbiguousOffset::Fold { before, .. } => before.seconds(),
        };
        Some(wall.saturating_sub(i64::from(offset).saturating_mul(1000)))
    }
}

fn civil_from_naive(local: NaiveDateTime) -> Option<civil::DateTime> {
    let year = i16::try_from(local.year()).ok()?;
    let month = i8::try_from(local.month()).ok()?;
    let day = i8::try_from(local.day()).ok()?;
    let hour = i8::try_from(local.hour()).ok()?;
    let minute = i8::try_from(local.minute()).ok()?;
    let second = i8::try_from(local.second()).ok()?;
    let millisecond = i32::try_from(local.and_utc().timestamp_subsec_millis()).ok()?;
    Some(civil::date(year, month, day).at(hour, minute, second, millisecond))
}

/// Validate and canonicalize one raw IANA zone selector.
///
/// A zone identity is stored on durable records and resolved again by another
/// process, so a legacy alias is answered by the platform-canonical name.
/// Abbreviations, numeric offsets, single-segment names, and unknown names are
/// refused.
///
/// # Errors
///
/// Returns the reason the name is unusable.
pub fn canonicalize_time_zone(value: &str) -> Result<String, TimeZoneRejection> {
    if value.is_empty() {
        return Err(TimeZoneRejection::Blank);
    }
    if value.trim() != value {
        return Err(TimeZoneRejection::Padded);
    }
    if value != "UTC" && !is_iana_area_location(value) {
        return Err(TimeZoneRejection::NotAreaLocation);
    }
    // A legacy link resolves to its canonical spelling first: the bundled
    // database keeps the link name as the zone identity, while the oracle's
    // `Intl` answer is the canonical name.
    let zone = match alias_target(value) {
        Some(canonical) => Zone::parse(canonical)?,
        None => Zone::parse(value)?,
    };
    Ok(zone.name().to_owned())
}

fn is_iana_area_location(value: &str) -> bool {
    let mut segments = value.split('/');
    let Some(first) = segments.next() else {
        return false;
    };
    let mut first_characters = first.chars();
    if !first_characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic())
    {
        return false;
    }
    if !first_characters.all(is_iana_character) {
        return false;
    }
    let mut saw_location = false;
    for segment in segments {
        if segment.is_empty() || !segment.chars().all(is_iana_character) {
            return false;
        }
        saw_location = true;
    }
    saw_location
}

fn is_iana_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '+' | '.' | '-')
}

/// Legacy IANA links the platform still accepts; the value is the canonical
/// name the oracle's `Intl` answer yields.
const LEGACY_LINKS: &[(&str, &str)] = &[
    ("US/Eastern", "America/New_York"),
    ("US/Central", "America/Chicago"),
    ("US/Mountain", "America/Denver"),
    ("US/Pacific", "America/Los_Angeles"),
    ("US/Alaska", "America/Anchorage"),
    ("US/Aleutian", "America/Adak"),
    ("US/Arizona", "America/Phoenix"),
    ("US/Hawaii", "Pacific/Honolulu"),
    ("US/Samoa", "Pacific/Pago_Pago"),
    ("Canada/Atlantic", "America/Halifax"),
    ("Canada/Central", "America/Winnipeg"),
    ("Canada/Eastern", "America/Toronto"),
    ("Canada/Mountain", "America/Edmonton"),
    ("Canada/Newfoundland", "America/St_Johns"),
    ("Canada/Pacific", "America/Vancouver"),
    ("Mexico/General", "America/Mexico_City"),
    ("Brazil/East", "America/Sao_Paulo"),
    ("Europe/Kiev", "Europe/Kyiv"),
    ("Asia/Calcutta", "Asia/Kolkata"),
    ("Asia/Katmandu", "Asia/Kathmandu"),
    ("Asia/Rangoon", "Asia/Yangon"),
    ("Asia/Saigon", "Asia/Ho_Chi_Minh"),
    ("Asia/Chongqing", "Asia/Shanghai"),
    ("Asia/Harbin", "Asia/Shanghai"),
    ("Asia/Kashgar", "Asia/Urumqi"),
    ("Australia/Canberra", "Australia/Sydney"),
    ("Australia/NSW", "Australia/Sydney"),
    ("Australia/Victoria", "Australia/Melbourne"),
    ("Pacific/Enderbury", "Pacific/Kanton"),
    ("Pacific/Truk", "Pacific/Chuuk"),
    ("Atlantic/Faeroe", "Atlantic/Faroe"),
    ("America/Buenos_Aires", "America/Argentina/Buenos_Aires"),
    ("America/Godthab", "America/Nuuk"),
    ("Africa/Asmera", "Africa/Asmara"),
    ("Asia/Istanbul", "Europe/Istanbul"),
    ("Europe/Nicosia", "Asia/Nicosia"),
];

fn alias_target(value: &str) -> Option<&'static str> {
    LEGACY_LINKS
        .iter()
        .find(|(alias, _)| *alias == value)
        .map(|(_, canonical)| *canonical)
}

/// Render an instant in an explicit zone with second precision and its numeric
/// offset, matching the oracle's `formatScheduleLocalTime` output.
#[must_use]
pub fn format_zoned_second(instant: i64, zone: &Zone) -> Option<String> {
    let local = zone.local_of(instant)?;
    let offset = zone.offset_seconds(instant)?;
    let sign = if offset < 0 { '-' } else { '+' };
    let magnitude = offset.unsigned_abs();
    Some(format!(
        "{}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        format_date(local.date()),
        local.hour(),
        local.minute(),
        local.second(),
        magnitude / 3600,
        (magnitude % 3600) / 60,
    ))
}

fn format_date(date: NaiveDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

/// Convert a wall-clock value stored as UTC-shaped epoch milliseconds.
#[must_use]
pub fn instant_to_naive(instant: i64) -> Option<NaiveDateTime> {
    DateTime::from_timestamp_millis(instant).map(|datetime| datetime.naive_utc())
}

/// Store a naive wall-clock value as UTC-shaped epoch milliseconds.
#[must_use]
pub fn naive_to_instant(naive: NaiveDateTime) -> i64 {
    naive.and_utc().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_the_canonical_profile() {
        assert_eq!(
            format_four_digit_year_instant(0).as_deref(),
            Some("1970-01-01T00:00:00.000Z")
        );
        assert_eq!(
            four_digit_year_epoch("2026-09-16T00:00:00.000Z").expect("canonical"),
            1_789_516_800_000
        );
        assert_eq!(
            four_digit_year_epoch("2026-09-16T00:00:00Z"),
            Err(InstantRejection::NotRfc3339)
        );
        assert_eq!(
            four_digit_year_epoch("2026-02-30T00:00:00.000Z"),
            Err(InstantRejection::NotACalendarDate)
        );
        assert_eq!(
            four_digit_year_epoch("0000-01-01T00:00:00.000Z"),
            Err(InstantRejection::OutOfRange)
        );
    }

    #[test]
    fn canonicalizes_iana_names_and_links() {
        assert_eq!(canonicalize_time_zone("UTC").as_deref(), Ok("UTC"));
        assert_eq!(
            canonicalize_time_zone("US/Eastern").as_deref(),
            Ok("America/New_York")
        );
        assert_eq!(
            canonicalize_time_zone("EST"),
            Err(TimeZoneRejection::NotAreaLocation)
        );
        assert_eq!(
            canonicalize_time_zone(" UTC"),
            Err(TimeZoneRejection::Padded)
        );
        assert_eq!(
            canonicalize_time_zone("Not/A_Zone"),
            Err(TimeZoneRejection::Unsupported)
        );
    }

    #[test]
    fn resolves_overlaps_and_gaps() {
        let eastern = Zone::parse("America/New_York").expect("zone");
        let gap = NaiveDate::from_ymd_opt(2026, 3, 8)
            .expect("date")
            .and_hms_opt(2, 30, 0)
            .expect("time");
        assert_eq!(eastern.resolve_local(gap), None);
        let overlap = NaiveDate::from_ymd_opt(2026, 11, 1)
            .expect("date")
            .and_hms_opt(1, 30, 0)
            .expect("time");
        assert_eq!(
            eastern.resolve_local(overlap),
            Some(1_793_511_000_000),
            "earlier instant of the repeated wall time"
        );
        // The US rule keeps 02:30 nonexistent in the far-future years the
        // oracle's own spec exercises.
        let far_gap = NaiveDate::from_ymd_opt(2100, 3, 14)
            .expect("date")
            .and_hms_opt(2, 30, 0)
            .expect("time");
        assert_eq!(eastern.resolve_local(far_gap), None);
    }

    #[test]
    fn renders_zoned_seconds_with_numeric_offsets() {
        let singapore = Zone::parse("Asia/Singapore").expect("zone");
        let epoch = four_digit_year_epoch("2026-09-16T00:00:00.000Z").expect("instant");
        assert_eq!(
            format_zoned_second(epoch, &singapore).as_deref(),
            Some("2026-09-16T08:00:00+08:00")
        );
        assert_eq!(
            format_zoned_second(epoch, &Zone::utc()).as_deref(),
            Some("2026-09-16T00:00:00+00:00")
        );
    }
}
