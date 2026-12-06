//! Host task records, timing validation, occurrence selection, and reminder
//! framing.
//!
//! Ports the record and timing policy of the pinned oracle's
//! `@deepseek-ai/dsh-schedule` domain module: the stable input codes and
//! diagnostics, the seven timing kinds, the four-digit-year instant profile,
//! and the fixed reminder framing text.

use chrono::{Datelike, NaiveDate, NaiveDateTime};
use serde_json::{Value, json};

use crate::instant::{
    self, Zone, canonicalize_time_zone, format_four_digit_year_instant, four_digit_year_epoch,
    is_four_digit_year_instant, parse_offset_instant,
};
use crate::rrule::{RRule, Rejection as RecurrenceRejection};

/// Minimum supported fixed-rate interval.
pub const MIN_EVERY_INTERVAL_SECONDS: i64 = 60;

/// Maximum stored task title length.
pub const MAX_TITLE_LENGTH: usize = 120;

/// Stable diagnostic for a title that is missing or empty after trimming.
pub const REQUIRED_TITLE_MESSAGE: &str = "title is required and must be non-empty after trimming.";

/// Stable diagnostic for a page request outside the accepted bounds.
pub const LIST_BOUNDS_MESSAGE: &str =
    "limit must be 1-500 and offset must be a non-negative integer.";

/// One model-supplied Schedule input failure with its stable code.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ScheduleInputError {
    /// Stable machine code.
    pub code: &'static str,
    /// Stable public diagnostic.
    pub message: String,
}

impl ScheduleInputError {
    /// Build one stable input failure.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// The stable refusal of a title that is missing or blank.
    #[must_use]
    pub fn required_title() -> Self {
        Self::new("invalid_prompt", REQUIRED_TITLE_MESSAGE)
    }

    /// The stable refusal of a resume without a future occurrence.
    #[must_use]
    pub fn no_future_occurrence() -> Self {
        Self::new(
            "not_future",
            "This task has no future occurrence. Set a future schedule before resuming it.",
        )
    }
}

/// Lifecycle state of one stored task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    /// The task has a timer obligation.
    Active,
    /// The task keeps its next occurrence but delivers nothing.
    Paused,
    /// The task can deliver nothing more.
    Ended,
}

impl TaskStatus {
    /// The wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Ended => "ended",
        }
    }

    /// Parse a wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "ended" => Some(Self::Ended),
            _ => None,
        }
    }
}

/// Timing accepted by the shared management API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleTiming {
    /// Delayed one-shot.
    After {
        /// Positive delay in seconds.
        after_seconds: i64,
    },
    /// Absolute one-shot from an explicit-offset string or local calendar.
    At(Value),
    /// Fixed-rate recurrence.
    Every {
        /// Interval in seconds.
        every_seconds: i64,
    },
    /// Daily wall-clock recurrence.
    Daily {
        /// Local clock time.
        time: String,
        /// Explicit IANA zone.
        time_zone: String,
    },
    /// Weekly wall-clock recurrence.
    Weekly {
        /// Local clock time.
        time: String,
        /// Explicit IANA zone.
        time_zone: String,
        /// ISO weekdays, Monday 1 through Sunday 7.
        weekdays: Vec<i64>,
    },
    /// Five-field cron recurrence.
    Cron {
        /// Five-field expression.
        expression: String,
        /// Explicit IANA zone.
        time_zone: String,
    },
    /// RFC 5545 recurrence.
    RRule {
        /// Two-line DTSTART and RRULE content.
        rrule: String,
    },
}

const TIMING_SELECTORS: [(&str, &str); 7] = [
    ("after", "after_seconds"),
    ("at", "at"),
    ("every", "every_seconds"),
    ("daily", "daily"),
    ("weekly", "weekly"),
    ("cron", "cron"),
    ("rrule", "rrule"),
];

impl ScheduleTiming {
    /// Read exactly one matching timing payload at the management boundary.
    ///
    /// # Errors
    ///
    /// Returns `invalid_rule` when the value is not exactly `kind` plus its
    /// matching selector.
    pub fn from_value(value: &Value) -> Result<Self, ScheduleInputError> {
        let Some(object) = value.as_object() else {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                "timing must contain exactly kind and its matching selector.",
            ));
        };
        let Some(kind) = object.get("kind").and_then(Value::as_str) else {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                "timing must contain exactly kind and its matching selector.",
            ));
        };
        let Some((_, selector)) = TIMING_SELECTORS.iter().find(|(name, _)| *name == kind) else {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                "timing must contain exactly kind and its matching selector.",
            ));
        };
        if object.len() != 2 || !object.contains_key(*selector) {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                "timing must contain exactly kind and its matching selector.",
            ));
        }
        let payload = object.get(*selector).expect("selector");
        Ok(match kind {
            "after" => Self::After {
                after_seconds: payload.as_i64().unwrap_or(0),
            },
            "at" => Self::At(payload.clone()),
            "every" => Self::Every {
                every_seconds: payload.as_i64().unwrap_or(0),
            },
            "daily" => {
                let time = payload
                    .get("time")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let time_zone = payload
                    .get("time_zone")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Self::Daily {
                    time: time.to_owned(),
                    time_zone: time_zone.to_owned(),
                }
            }
            "weekly" => {
                let weekdays = payload
                    .get("weekdays")
                    .and_then(Value::as_array)
                    .map(|values| values.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                Self::Weekly {
                    time: payload
                        .get("time")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    time_zone: payload
                        .get("time_zone")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    weekdays,
                }
            }
            "cron" => Self::Cron {
                expression: payload
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                time_zone: payload
                    .get("time_zone")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            _ => Self::RRule {
                rrule: payload.as_str().unwrap_or_default().to_owned(),
            },
        })
    }

    /// The canonical timing selector this record exposes to editors.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::After { after_seconds } => {
                json!({"kind": "after", "after_seconds": after_seconds})
            }
            Self::At(at) => json!({"kind": "at", "at": at}),
            Self::Every { every_seconds } => {
                json!({"kind": "every", "every_seconds": every_seconds})
            }
            Self::Daily { time, time_zone } => {
                json!({"kind": "daily", "daily": {"time": time, "time_zone": time_zone}})
            }
            Self::Weekly {
                time,
                time_zone,
                weekdays,
            } => json!({"kind": "weekly", "weekly": {
                "time": time, "time_zone": time_zone, "weekdays": weekdays
            }}),
            Self::Cron {
                expression,
                time_zone,
            } => json!({"kind": "cron", "cron": {
                "expression": expression, "time_zone": time_zone
            }}),
            Self::RRule { rrule } => json!({"kind": "rrule", "rrule": rrule}),
        }
    }
}

/// One durable timing record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleRecord {
    /// Delayed one-shot reminder.
    After {
        /// Task identity.
        id: String,
        /// Required stored task name.
        title: String,
        /// Trimmed reminder content.
        prompt: String,
        /// Positive delay in seconds.
        after_seconds: i64,
        /// Canonical UTC target.
        scheduled_at: String,
    },
    /// Absolute one-shot reminder.
    At {
        /// Task identity.
        id: String,
        /// Required stored task name.
        title: String,
        /// Trimmed reminder content.
        prompt: String,
        /// Canonical UTC target.
        scheduled_at: String,
    },
    /// Fixed-rate reminder.
    Every {
        /// Task identity.
        id: String,
        /// Required stored task name.
        title: String,
        /// Trimmed reminder content.
        prompt: String,
        /// Interval in seconds.
        every_seconds: i64,
        /// Next anchor-aligned occurrence.
        scheduled_at: String,
    },
    /// Daily wall-clock reminder.
    Daily {
        /// Task identity.
        id: String,
        /// Required stored task name.
        title: String,
        /// Trimmed reminder content.
        prompt: String,
        /// Local time normalized to `HH:mm:ss.SSS`.
        time: String,
        /// Explicit canonical IANA zone.
        time_zone: String,
        /// Committed next UTC instant.
        scheduled_at: String,
    },
    /// Weekly wall-clock reminder.
    Weekly {
        /// Task identity.
        id: String,
        /// Required stored task name.
        title: String,
        /// Trimmed reminder content.
        prompt: String,
        /// Local time normalized to `HH:mm:ss.SSS`.
        time: String,
        /// Explicit canonical IANA zone.
        time_zone: String,
        /// Unique ascending ISO weekdays.
        weekdays: Vec<i64>,
        /// Committed next UTC instant.
        scheduled_at: String,
    },
    /// Cron wall-clock reminder.
    Cron {
        /// Task identity.
        id: String,
        /// Required stored task name.
        title: String,
        /// Trimmed reminder content.
        prompt: String,
        /// Canonical five-field expression.
        expression: String,
        /// Explicit canonical IANA zone.
        time_zone: String,
        /// Committed next UTC instant.
        scheduled_at: String,
    },
    /// RFC 5545 recurrence.
    RRule {
        /// Task identity.
        id: String,
        /// Required stored task name.
        title: String,
        /// Trimmed reminder content.
        prompt: String,
        /// One normalized DTSTART line and one RRULE line.
        rrule: String,
        /// Next unaccepted occurrence.
        scheduled_at: String,
    },
}

impl ScheduleRecord {
    /// Task identity.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::After { id, .. }
            | Self::At { id, .. }
            | Self::Every { id, .. }
            | Self::Daily { id, .. }
            | Self::Weekly { id, .. }
            | Self::Cron { id, .. }
            | Self::RRule { id, .. } => id,
        }
    }

    /// Stored task name.
    #[must_use]
    pub fn title(&self) -> &str {
        match self {
            Self::After { title, .. }
            | Self::At { title, .. }
            | Self::Every { title, .. }
            | Self::Daily { title, .. }
            | Self::Weekly { title, .. }
            | Self::Cron { title, .. }
            | Self::RRule { title, .. } => title,
        }
    }

    /// Stored instruction.
    #[must_use]
    pub fn prompt(&self) -> &str {
        match self {
            Self::After { prompt, .. }
            | Self::At { prompt, .. }
            | Self::Every { prompt, .. }
            | Self::Daily { prompt, .. }
            | Self::Weekly { prompt, .. }
            | Self::Cron { prompt, .. }
            | Self::RRule { prompt, .. } => prompt,
        }
    }

    /// Committed next occurrence.
    #[must_use]
    pub fn scheduled_at(&self) -> &str {
        match self {
            Self::After { scheduled_at, .. }
            | Self::At { scheduled_at, .. }
            | Self::Every { scheduled_at, .. }
            | Self::Daily { scheduled_at, .. }
            | Self::Weekly { scheduled_at, .. }
            | Self::Cron { scheduled_at, .. }
            | Self::RRule { scheduled_at, .. } => scheduled_at,
        }
    }

    /// A copy whose committed occurrence is `at`, preserving every other
    /// field. Used to frame a manual delivery at the delivery time.
    #[must_use]
    pub fn with_scheduled_at(&self, at: &str) -> Self {
        match self {
            Self::After {
                id,
                title,
                prompt,
                after_seconds,
                ..
            } => Self::After {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                after_seconds: *after_seconds,
                scheduled_at: at.to_owned(),
            },
            Self::At {
                id, title, prompt, ..
            } => Self::At {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                scheduled_at: at.to_owned(),
            },
            Self::Every {
                id,
                title,
                prompt,
                every_seconds,
                ..
            } => Self::Every {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                every_seconds: *every_seconds,
                scheduled_at: at.to_owned(),
            },
            Self::Daily {
                id,
                title,
                prompt,
                time,
                time_zone,
                ..
            } => Self::Daily {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                time: time.clone(),
                time_zone: time_zone.clone(),
                scheduled_at: at.to_owned(),
            },
            Self::Weekly {
                id,
                title,
                prompt,
                time,
                time_zone,
                weekdays,
                ..
            } => Self::Weekly {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                time: time.clone(),
                time_zone: time_zone.clone(),
                weekdays: weekdays.clone(),
                scheduled_at: at.to_owned(),
            },
            Self::Cron {
                id,
                title,
                prompt,
                expression,
                time_zone,
                ..
            } => Self::Cron {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                expression: expression.clone(),
                time_zone: time_zone.clone(),
                scheduled_at: at.to_owned(),
            },
            Self::RRule {
                id,
                title,
                prompt,
                rrule,
                ..
            } => Self::RRule {
                id: id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                rrule: rrule.clone(),
                scheduled_at: at.to_owned(),
            },
        }
    }

    /// The timing kind wire name.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::After { .. } => "after",
            Self::At { .. } => "at",
            Self::Every { .. } => "every",
            Self::Daily { .. } => "daily",
            Self::Weekly { .. } => "weekly",
            Self::Cron { .. } => "cron",
            Self::RRule { .. } => "rrule",
        }
    }

    /// The authoritative zone that renders this record's local time.
    #[must_use]
    pub fn zone(&self) -> Zone {
        let name = match self {
            Self::Daily { time_zone, .. }
            | Self::Weekly { time_zone, .. }
            | Self::Cron { time_zone, .. } => Some(time_zone.as_str()),
            Self::RRule { rrule, .. } => return rrule_zone(rrule),
            Self::After { .. } | Self::At { .. } | Self::Every { .. } => None,
        };
        name.and_then(|name| Zone::parse(name).ok())
            .unwrap_or_else(Zone::utc)
    }

    /// The editable timing selector.
    #[must_use]
    pub fn timing(&self) -> ScheduleTiming {
        match self {
            Self::After { .. } | Self::At { .. } => {
                ScheduleTiming::At(Value::String(self.scheduled_at().to_owned()))
            }
            Self::Every { every_seconds, .. } => ScheduleTiming::Every {
                every_seconds: *every_seconds,
            },
            Self::Daily {
                time, time_zone, ..
            } => ScheduleTiming::Daily {
                time: time.clone(),
                time_zone: time_zone.clone(),
            },
            Self::Weekly {
                time,
                time_zone,
                weekdays,
                ..
            } => ScheduleTiming::Weekly {
                time: time.clone(),
                time_zone: time_zone.clone(),
                weekdays: weekdays.clone(),
            },
            Self::Cron {
                expression,
                time_zone,
                ..
            } => ScheduleTiming::Cron {
                expression: expression.clone(),
                time_zone: time_zone.clone(),
            },
            Self::RRule { rrule, .. } => ScheduleTiming::RRule {
                rrule: rrule.clone(),
            },
        }
    }

    /// Canonical lossless JSON form.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::After {
                id,
                title,
                prompt,
                after_seconds,
                scheduled_at,
            } => json!({
                "kind": "after", "id": id, "title": title, "prompt": prompt,
                "afterSeconds": after_seconds, "scheduledAt": scheduled_at
            }),
            Self::At {
                id,
                title,
                prompt,
                scheduled_at,
            } => json!({
                "kind": "at", "id": id, "title": title, "prompt": prompt,
                "scheduledAt": scheduled_at
            }),
            Self::Every {
                id,
                title,
                prompt,
                every_seconds,
                scheduled_at,
            } => json!({
                "kind": "every", "id": id, "title": title, "prompt": prompt,
                "everySeconds": every_seconds, "scheduledAt": scheduled_at
            }),
            Self::Daily {
                id,
                title,
                prompt,
                time,
                time_zone,
                scheduled_at,
            } => json!({
                "kind": "daily", "id": id, "title": title, "prompt": prompt,
                "time": time, "timeZone": time_zone, "scheduledAt": scheduled_at
            }),
            Self::Weekly {
                id,
                title,
                prompt,
                time,
                time_zone,
                weekdays,
                scheduled_at,
            } => json!({
                "kind": "weekly", "id": id, "title": title, "prompt": prompt,
                "time": time, "timeZone": time_zone, "weekdays": weekdays,
                "scheduledAt": scheduled_at
            }),
            Self::Cron {
                id,
                title,
                prompt,
                expression,
                time_zone,
                scheduled_at,
            } => json!({
                "kind": "cron", "id": id, "title": title, "prompt": prompt,
                "expression": expression, "timeZone": time_zone, "scheduledAt": scheduled_at
            }),
            Self::RRule {
                id,
                title,
                prompt,
                rrule,
                scheduled_at,
            } => json!({
                "kind": "rrule", "id": id, "title": title, "prompt": prompt,
                "rrule": rrule, "scheduledAt": scheduled_at
            }),
        }
    }

    /// Decode one durable record.
    ///
    /// # Errors
    ///
    /// Returns the oracle's durable-log diagnostic.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("schedule record must be an object".to_owned());
        };
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| "schedule record must be an object".to_owned())?;
        let expected: &[&str] = match kind {
            "after" => &[
                "id",
                "kind",
                "title",
                "prompt",
                "afterSeconds",
                "scheduledAt",
            ],
            "at" => &["id", "kind", "title", "prompt", "scheduledAt"],
            "every" => &[
                "id",
                "kind",
                "title",
                "prompt",
                "everySeconds",
                "scheduledAt",
            ],
            "daily" => &[
                "id",
                "kind",
                "title",
                "prompt",
                "time",
                "timeZone",
                "scheduledAt",
            ],
            "weekly" => &[
                "id",
                "kind",
                "title",
                "prompt",
                "time",
                "timeZone",
                "weekdays",
                "scheduledAt",
            ],
            "cron" => &[
                "id",
                "kind",
                "title",
                "prompt",
                "expression",
                "timeZone",
                "scheduledAt",
            ],
            "rrule" => &["id", "kind", "title", "prompt", "rrule", "scheduledAt"],
            _ => {
                return Err("schedule kind must be \"after\", \"at\", \"every\", \"daily\", \"weekly\", \"cron\", or \"rrule\"".to_owned());
            }
        };
        let title = decode_stored_title(object.get("title"))?;
        if !has_exact_keys(object, expected) {
            return Err(match kind {
                "rrule" => "rrule schedule must contain exactly id, kind, title, prompt, rrule, and scheduledAt".to_owned(),
                "after" => "after schedule must contain exactly id, kind, title, prompt, afterSeconds, and scheduledAt".to_owned(),
                "at" => "at schedule must contain exactly id, kind, title, prompt, and scheduledAt".to_owned(),
                "every" => "every schedule must contain exactly id, kind, title, prompt, everySeconds, and scheduledAt".to_owned(),
                _ => format!("{kind} schedule must contain exactly its documented fields"),
            });
        }
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.trim() == *id)
            .ok_or_else(|| {
                "schedule id must be a non-empty string without surrounding whitespace".to_owned()
            })?
            .to_owned();
        let prompt = object
            .get("prompt")
            .and_then(Value::as_str)
            .filter(|prompt| !prompt.is_empty() && prompt.trim() == *prompt)
            .ok_or_else(|| "schedule prompt must be non-empty and already trimmed".to_owned())?;
        let scheduled_at = decode_instant(object.get("scheduledAt"))?;
        Ok(match kind {
            "after" => {
                let after_seconds = object
                    .get("afterSeconds")
                    .and_then(Value::as_i64)
                    .filter(|seconds| *seconds > 0)
                    .ok_or_else(|| "afterSeconds must be a positive safe integer".to_owned())?;
                Self::After {
                    id,
                    title,
                    prompt: prompt.to_owned(),
                    after_seconds,
                    scheduled_at,
                }
            }
            "at" => Self::At {
                id,
                title,
                prompt: prompt.to_owned(),
                scheduled_at,
            },
            "every" => {
                let every_seconds = object
                    .get("everySeconds")
                    .and_then(Value::as_i64)
                    .filter(|seconds| *seconds >= MIN_EVERY_INTERVAL_SECONDS)
                    .ok_or_else(|| {
                        format!(
                            "everySeconds must be a safe integer of at least {MIN_EVERY_INTERVAL_SECONDS}"
                        )
                    })?;
                Self::Every {
                    id,
                    title,
                    prompt: prompt.to_owned(),
                    every_seconds,
                    scheduled_at,
                }
            }
            "daily" => {
                let time = normalize_stored_time(object.get("time"), "daily")?;
                let time_zone = object
                    .get("timeZone")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "daily time and timeZone must be strings".to_owned())?
                    .to_owned();
                Self::Daily {
                    id,
                    title,
                    prompt: prompt.to_owned(),
                    time,
                    time_zone,
                    scheduled_at,
                }
            }
            "weekly" => {
                let time = normalize_stored_time(object.get("time"), "weekly")?;
                let time_zone = object
                    .get("timeZone")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "weekly time and timeZone must be strings".to_owned())?
                    .to_owned();
                let weekdays = object
                    .get("weekdays")
                    .and_then(Value::as_array)
                    .map(|values| values.iter().filter_map(Value::as_i64).collect::<Vec<_>>())
                    .filter(|values| !values.is_empty())
                    .ok_or_else(|| {
                        "weekly weekdays must be normalized to unique ascending ISO weekday numbers"
                            .to_owned()
                    })?;
                Self::Weekly {
                    id,
                    title,
                    prompt: prompt.to_owned(),
                    time,
                    time_zone,
                    weekdays,
                    scheduled_at,
                }
            }
            "cron" => Self::Cron {
                id,
                title,
                prompt: prompt.to_owned(),
                expression: object
                    .get("expression")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "cron expression and timeZone must be strings".to_owned())?
                    .to_owned(),
                time_zone: object
                    .get("timeZone")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "cron expression and timeZone must be strings".to_owned())?
                    .to_owned(),
                scheduled_at,
            },
            _ => {
                let rrule = object
                    .get("rrule")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "schedule rrule must be a string".to_owned())?;
                let normalized = normalize_rrule(rrule)
                    .map_err(|error| format!("invalid schedule rrule: {error:?}"))?;
                if normalized != rrule {
                    return Err("schedule rrule must be normalized".to_owned());
                }
                Self::RRule {
                    id,
                    title,
                    prompt: prompt.to_owned(),
                    rrule: rrule.to_owned(),
                    scheduled_at,
                }
            }
        })
    }
}

fn normalize_stored_time(value: Option<&Value>, selector: &str) -> Result<String, String> {
    let raw = value
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{selector} time and timeZone must be strings"))?;
    let normalized = normalize_clock_time(raw)
        .ok_or_else(|| format!("{selector} time must be normalized to HH:mm:ss.SSS"))?;
    if normalized != raw {
        return Err(format!(
            "{selector} time must be normalized to HH:mm:ss.SSS"
        ));
    }
    Ok(normalized)
}

fn has_exact_keys(object: &serde_json::Map<String, Value>, expected: &[&str]) -> bool {
    expected.iter().all(|key| object.contains_key(*key)) && object.len() == expected.len()
}

fn decode_stored_title(value: Option<&Value>) -> Result<String, String> {
    let Some(title) = value.and_then(Value::as_str) else {
        return Err(REQUIRED_TITLE_MESSAGE.to_owned());
    };
    if title.trim().is_empty() {
        return Err(REQUIRED_TITLE_MESSAGE.to_owned());
    }
    if title.chars().count() > MAX_TITLE_LENGTH {
        return Err(format!(
            "title must be at most {MAX_TITLE_LENGTH} characters"
        ));
    }
    if title.trim() != title {
        return Err("title must be a trimmed string".to_owned());
    }
    Ok(title.to_owned())
}

fn decode_instant(value: Option<&Value>) -> Result<String, String> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Err(
            "scheduledAt must be a canonical four-digit-year RFC 3339 UTC instant".to_owned(),
        );
    };
    match four_digit_year_epoch(text) {
        Ok(_) => Ok(text.to_owned()),
        Err(instant::InstantRejection::NotACalendarDate) => {
            Err("scheduledAt is not a real UTC calendar instant".to_owned())
        }
        Err(_) => {
            Err("scheduledAt must be a canonical four-digit-year RFC 3339 UTC instant".to_owned())
        }
    }
}

/// Validate the title supplied at creation.
///
/// # Errors
///
/// Returns `invalid_prompt` for a missing, blank-after-trim, or over-long
/// title.
pub fn schedule_title(title: &str) -> Result<String, ScheduleInputError> {
    if title.trim().is_empty() {
        return Err(ScheduleInputError::required_title());
    }
    let normalized = title.trim();
    if normalized.chars().count() > MAX_TITLE_LENGTH {
        return Err(ScheduleInputError::new(
            "invalid_prompt",
            format!("title must be at most {MAX_TITLE_LENGTH} characters."),
        ));
    }
    Ok(normalized.to_owned())
}

/// Require a safe, representable, strictly future UTC target.
///
/// # Errors
///
/// Returns `time_out_of_range` or `not_future`.
pub fn future_instant(epoch: i64, now: i64) -> Result<String, ScheduleInputError> {
    let Some(instant) = format_four_digit_year_instant(epoch) else {
        return Err(ScheduleInputError::new(
            "time_out_of_range",
            "The scheduled time must be representable as a four-digit-year RFC 3339 UTC instant.",
        ));
    };
    if !is_four_digit_year_instant(now) || epoch <= now {
        return Err(ScheduleInputError::new(
            "not_future",
            "The scheduled time must be strictly in the future.",
        ));
    }
    Ok(instant)
}

/// Validate and normalize the supported RFC 5545 recurrence content.
///
/// # Errors
///
/// Returns the stable Schedule code for the recurrence refusal.
pub fn normalize_rrule(value: &str) -> Result<String, ScheduleInputError> {
    RRule::parse(value, false)
        .map(|rule| rule.expression().to_owned())
        .map_err(recurrence_error)
}

fn recurrence_error(rejection: crate::rrule::RRuleRejection) -> ScheduleInputError {
    let code = match rejection.reason {
        RecurrenceRejection::Syntax => "invalid_rule",
        RecurrenceRejection::TimeZone => "invalid_time_zone",
        RecurrenceRejection::Density => "frequency_too_high",
    };
    ScheduleInputError::new(code, rejection.detail)
}

/// Create one Host task record with its first committed occurrence.
///
/// # Errors
///
/// Returns the stable Schedule input refusal for the timing kind.
pub fn create_record(
    id: &str,
    title: &str,
    prompt: &str,
    timing: &ScheduleTiming,
    now: i64,
) -> Result<ScheduleRecord, ScheduleInputError> {
    match timing {
        ScheduleTiming::RRule { rrule } => create_rrule_record(id, title, prompt, rrule, now),
        ScheduleTiming::After { after_seconds } => {
            let normalized_title = schedule_title(title)?;
            let normalized_prompt = normalized_prompt(prompt)?;
            if *after_seconds <= 0 || *after_seconds > i64::MAX / 1_000 {
                return Err(ScheduleInputError::new(
                    "invalid_rule",
                    "after_seconds must be a positive safe integer.",
                ));
            }
            let target = now
                .checked_add(after_seconds.saturating_mul(1_000))
                .ok_or_else(|| {
                    ScheduleInputError::new(
                        "time_out_of_range",
                        "The scheduled time must be representable as a four-digit-year RFC 3339 UTC instant.",
                    )
                })?;
            Ok(ScheduleRecord::After {
                id: id.to_owned(),
                title: normalized_title,
                prompt: normalized_prompt,
                after_seconds: *after_seconds,
                scheduled_at: future_instant(target, now)?,
            })
        }
        ScheduleTiming::At(at) => {
            let normalized_title = schedule_title(title)?;
            let normalized_prompt = normalized_prompt(prompt)?;
            let target = parse_at_input(at)?;
            Ok(ScheduleRecord::At {
                id: id.to_owned(),
                title: normalized_title,
                prompt: normalized_prompt,
                scheduled_at: future_instant(target, now)?,
            })
        }
        ScheduleTiming::Every { every_seconds } => {
            let normalized_title = schedule_title(title)?;
            let normalized_prompt = normalized_prompt(prompt)?;
            if *every_seconds < MIN_EVERY_INTERVAL_SECONDS {
                return Err(ScheduleInputError::new(
                    "frequency_too_high",
                    format!("every_seconds must be at least {MIN_EVERY_INTERVAL_SECONDS}."),
                ));
            }
            let interval = every_seconds.saturating_mul(1_000);
            let target = now.checked_add(interval).ok_or_else(|| {
                ScheduleInputError::new(
                    "time_out_of_range",
                    "The scheduled time must be representable as a four-digit-year RFC 3339 UTC instant.",
                )
            })?;
            Ok(ScheduleRecord::Every {
                id: id.to_owned(),
                title: normalized_title,
                prompt: normalized_prompt,
                every_seconds: *every_seconds,
                scheduled_at: future_instant(target, now)?,
            })
        }
        ScheduleTiming::Daily { time, time_zone } => {
            let normalized_title = schedule_title(title)?;
            let normalized_prompt = normalized_prompt(prompt)?;
            let time = normalize_clock_time(time).ok_or_else(|| {
                ScheduleInputError::new(
                    "invalid_rule",
                    "daily must contain exactly time and time_zone, with time HH:mm:ss and optional 1-3 fractional digits.",
                )
            })?;
            let time_zone = canonicalize_time_zone(time_zone).map_err(time_zone_error)?;
            let scheduled_at = next_daily_target(&time, &time_zone, now, None).ok_or_else(|| {
                ScheduleInputError::new(
                    "time_out_of_range",
                    "No future daily occurrence is representable as a four-digit-year UTC instant.",
                )
            })?;
            Ok(ScheduleRecord::Daily {
                id: id.to_owned(),
                title: normalized_title,
                prompt: normalized_prompt,
                time,
                time_zone,
                scheduled_at,
            })
        }
        ScheduleTiming::Weekly {
            time,
            time_zone,
            weekdays,
        } => {
            let normalized_title = schedule_title(title)?;
            let normalized_prompt = normalized_prompt(prompt)?;
            let time = normalize_clock_time(time).ok_or_else(|| {
                ScheduleInputError::new(
                    "invalid_rule",
                    "weekly must contain exactly time, time_zone, and weekdays, with time HH:mm:ss and optional 1-3 fractional digits.",
                )
            })?;
            let time_zone = canonicalize_time_zone(time_zone).map_err(time_zone_error)?;
            let weekdays = normalize_weekdays(weekdays)?;
            let scheduled_at = next_weekly_target(&time, &time_zone, &weekdays, now, None)
                .ok_or_else(|| {
                    ScheduleInputError::new(
                        "time_out_of_range",
                        "No future weekly occurrence is representable as a four-digit-year UTC instant.",
                    )
                })?;
            Ok(ScheduleRecord::Weekly {
                id: id.to_owned(),
                title: normalized_title,
                prompt: normalized_prompt,
                time,
                time_zone,
                weekdays,
                scheduled_at,
            })
        }
        ScheduleTiming::Cron { .. } => Err(ScheduleInputError::new(
            "invalid_rule",
            "Cron timing is not supported by this Host port; use an rrule.",
        )),
    }
}

fn normalized_prompt(prompt: &str) -> Result<String, ScheduleInputError> {
    let normalized = prompt.trim();
    if normalized.is_empty() {
        return Err(ScheduleInputError::new(
            "invalid_prompt",
            "prompt must be non-empty after trimming.",
        ));
    }
    Ok(normalized.to_owned())
}

fn time_zone_error(rejection: instant::TimeZoneRejection) -> ScheduleInputError {
    match rejection {
        instant::TimeZoneRejection::NotCanonicalShape => ScheduleInputError::new(
            "invalid_time_zone",
            "time_zone must resolve to UTC or an IANA Area/Location name.",
        ),
        _ => ScheduleInputError::new(
            "invalid_time_zone",
            "time_zone must be UTC or a valid IANA Area/Location name.",
        ),
    }
}

/// Create one RFC 5545 record with its first future occurrence.
fn create_rrule_record(
    id: &str,
    title: &str,
    prompt: &str,
    rrule: &str,
    now: i64,
) -> Result<ScheduleRecord, ScheduleInputError> {
    let normalized_title = schedule_title(title)?;
    let normalized_prompt = normalized_prompt(prompt)?;
    let prepared = RRule::parse(rrule, true).map_err(recurrence_error)?;
    first_rrule_record(id, &normalized_title, &normalized_prompt, &prepared, now)
}

fn first_rrule_record(
    id: &str,
    title: &str,
    prompt: &str,
    prepared: &RRule,
    now: i64,
) -> Result<ScheduleRecord, ScheduleInputError> {
    if !is_four_digit_year_instant(now) {
        return Err(ScheduleInputError::new(
            "time_out_of_range",
            "The recurrence reference time is outside the supported range.",
        ));
    }
    let Some(scheduled_at) = prepared.next(now) else {
        return Err(ScheduleInputError::new(
            "not_future",
            "rrule must contain an occurrence strictly in the future.",
        ));
    };
    Ok(ScheduleRecord::RRule {
        id: id.to_owned(),
        title: title.to_owned(),
        prompt: prompt.to_owned(),
        rrule: prepared.expression().to_owned(),
        scheduled_at,
    })
}

/// Update descriptive fields and optionally recompute the next occurrence.
///
/// # Errors
///
/// Returns the stable Schedule input refusal.
pub fn update_record(
    current: &ScheduleRecord,
    title: Option<&str>,
    prompt: Option<&str>,
    rrule: Option<&str>,
    now: i64,
    recompute: bool,
) -> Result<ScheduleRecord, ScheduleInputError> {
    let title = schedule_title(title.unwrap_or_else(|| current.title()))?;
    let prompt = normalized_prompt(prompt.unwrap_or_else(|| current.prompt()))?;
    let ScheduleRecord::RRule {
        id, rrule: stored, ..
    } = current
    else {
        // A non-RRULE record can only change its descriptive fields here; a
        // timing replacement goes through `create_record`.
        return Ok(match current {
            ScheduleRecord::After {
                id,
                after_seconds,
                scheduled_at,
                ..
            } => ScheduleRecord::After {
                id: id.clone(),
                title,
                prompt,
                after_seconds: *after_seconds,
                scheduled_at: scheduled_at.clone(),
            },
            ScheduleRecord::At {
                id, scheduled_at, ..
            } => ScheduleRecord::At {
                id: id.clone(),
                title,
                prompt,
                scheduled_at: scheduled_at.clone(),
            },
            ScheduleRecord::Every {
                id,
                every_seconds,
                scheduled_at,
                ..
            } => ScheduleRecord::Every {
                id: id.clone(),
                title,
                prompt,
                every_seconds: *every_seconds,
                scheduled_at: scheduled_at.clone(),
            },
            ScheduleRecord::Daily {
                id,
                time,
                time_zone,
                scheduled_at,
                ..
            } => ScheduleRecord::Daily {
                id: id.clone(),
                title,
                prompt,
                time: time.clone(),
                time_zone: time_zone.clone(),
                scheduled_at: scheduled_at.clone(),
            },
            ScheduleRecord::Weekly {
                id,
                time,
                time_zone,
                weekdays,
                scheduled_at,
                ..
            } => ScheduleRecord::Weekly {
                id: id.clone(),
                title,
                prompt,
                time: time.clone(),
                time_zone: time_zone.clone(),
                weekdays: weekdays.clone(),
                scheduled_at: scheduled_at.clone(),
            },
            ScheduleRecord::Cron {
                id,
                expression,
                time_zone,
                scheduled_at,
                ..
            } => ScheduleRecord::Cron {
                id: id.clone(),
                title,
                prompt,
                expression: expression.clone(),
                time_zone: time_zone.clone(),
                scheduled_at: scheduled_at.clone(),
            },
            ScheduleRecord::RRule { .. } => unreachable!("matched above"),
        });
    };
    let prepared = match rrule {
        Some(text) => RRule::parse(text, true).map_err(recurrence_error)?,
        None => RRule::parse(stored, false).map_err(recurrence_error)?,
    };
    if recompute {
        return first_rrule_record(id, &title, &prompt, &prepared, now);
    }
    Ok(ScheduleRecord::RRule {
        id: id.clone(),
        title,
        prompt,
        rrule: prepared.expression().to_owned(),
        scheduled_at: current.scheduled_at().to_owned(),
    })
}

/// Resolve the first future occurrence of a stored record's timing.
///
/// # Errors
///
/// Returns the stable Schedule refusal when no future occurrence exists.
pub fn next_occurrence(
    record: &ScheduleRecord,
    now: i64,
) -> Result<Option<String>, ScheduleInputError> {
    match record {
        ScheduleRecord::RRule { rrule, .. } => {
            let prepared = RRule::parse(rrule, false).map_err(recurrence_error)?;
            Ok(prepared.next(now))
        }
        ScheduleRecord::After { scheduled_at, .. } | ScheduleRecord::At { scheduled_at, .. } => {
            let saved = four_digit_year_epoch(scheduled_at).unwrap_or(i64::MIN);
            Ok((saved > now).then(|| scheduled_at.clone()))
        }
        ScheduleRecord::Every {
            every_seconds,
            scheduled_at,
            ..
        } => {
            let saved = four_digit_year_epoch(scheduled_at).unwrap_or(i64::MIN);
            if saved > now {
                return Ok(Some(scheduled_at.clone()));
            }
            let interval = every_seconds.saturating_mul(1_000);
            if interval <= 0 {
                return Ok(None);
            }
            let periods = (now - saved).div_euclid(interval) + 1;
            Ok(instant::format_four_digit_year_instant(
                saved.saturating_add(periods.saturating_mul(interval)),
            ))
        }
        ScheduleRecord::Daily {
            time, time_zone, ..
        } => Ok(next_daily_target(time, time_zone, now, None)),
        ScheduleRecord::Weekly {
            time,
            time_zone,
            weekdays,
            ..
        } => Ok(next_weekly_target(time, time_zone, weekdays, now, None)),
        ScheduleRecord::Cron { .. } => Err(ScheduleInputError::new(
            "invalid_rule",
            "Cron timing is not supported by this Host port; use an rrule.",
        )),
    }
}

/// Normalize one local `HH:mm:ss` time with optional one-to-three fractional
/// digits to `HH:mm:ss.SSS`.
#[must_use]
pub fn normalize_clock_time(value: &str) -> Option<String> {
    let (clock, fraction) = match value.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (value, None),
    };
    let mut parts = clock.split(':');
    let (Some(hour), Some(minute), Some(second), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let hour: u32 = parse_two_digits(hour)?;
    let minute: u32 = parse_two_digits(minute)?;
    let second: u32 = parse_two_digits(second)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let millis = match fraction {
        None => 0,
        Some(fraction) => {
            if fraction.is_empty() || fraction.len() > 3 {
                return None;
            }
            format!("{fraction:0<3}").parse::<u32>().ok()?
        }
    };
    Some(format!("{hour:02}:{minute:02}:{second:02}.{millis:03}"))
}

fn parse_two_digits(text: &str) -> Option<u32> {
    if text.len() != 2 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Normalize the explicit ISO weekday set.
///
/// # Errors
///
/// Returns `invalid_rule` for a non-array, out-of-range, or repeated weekday.
pub fn normalize_weekdays(values: &[i64]) -> Result<Vec<i64>, ScheduleInputError> {
    if values.is_empty() {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "weekly.weekdays must be a non-empty array of ISO weekday numbers.",
        ));
    }
    let mut ascending = Vec::new();
    for weekday in values {
        if !(1..=7).contains(weekday) {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                "weekly.weekdays must be ISO weekday numbers from 1 to 7.",
            ));
        }
        if ascending.contains(weekday) {
            return Err(ScheduleInputError::new(
                "invalid_rule",
                format!("weekly.weekdays must not repeat weekday {weekday}."),
            ));
        }
        ascending.push(*weekday);
    }
    ascending.sort_unstable();
    Ok(ascending)
}

fn parse_at_input(value: &Value) -> Result<i64, ScheduleInputError> {
    if let Some(text) = value.as_str() {
        return parse_offset_instant(text).map_err(|rejection| match rejection {
            instant::InstantRejection::NotRfc3339 => ScheduleInputError::new(
                "invalid_rule",
                "at must use YYYY-MM-DDTHH:mm:ss with optional 1-3 digit fractional seconds and an explicit Z or numeric offset.",
            ),
            instant::InstantRejection::InvalidNumericOffset => {
                ScheduleInputError::new("invalid_rule", "The at numeric offset is invalid.")
            }
            _ => ScheduleInputError::new(
                "invalid_rule",
                "The at value must be a real ISO calendar date and time.",
            ),
        });
    }
    let Some(object) = value.as_object() else {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "at must be an explicit-offset string or local calendar object.",
        ));
    };
    let expected = ["date", "time", "time_zone"];
    if !has_exact_keys(object, &expected) {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "Local at must contain exactly date, time, and time_zone.",
        ));
    }
    let (Some(date), Some(time)) = (
        object.get("date").and_then(Value::as_str),
        object.get("time").and_then(Value::as_str),
    ) else {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "Local at date and time must be strings.",
        ));
    };
    let Some(time_zone) = object.get("time_zone").and_then(Value::as_str) else {
        return Err(ScheduleInputError::new(
            "invalid_time_zone",
            "time_zone must be a string.",
        ));
    };
    let time_zone = canonicalize_time_zone(time_zone).map_err(time_zone_error)?;
    let zone = Zone::parse(&time_zone).map_err(time_zone_error)?;
    let Some(local) = parse_local_calendar(date, time) else {
        return Err(ScheduleInputError::new(
            "invalid_rule",
            "Local at requires date YYYY-MM-DD and time HH:mm:ss with optional one-to-three digit milliseconds.",
        ));
    };
    zone.resolve_local(local).ok_or_else(|| {
        ScheduleInputError::new(
            "invalid_rule",
            "The local at time does not exist in the selected time zone.",
        )
    })
}

fn parse_local_calendar(date: &str, time: &str) -> Option<NaiveDateTime> {
    let mut date_parts = date.split('-');
    let (Some(year), Some(month), Some(day), None) = (
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
    ) else {
        return None;
    };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    let year: i32 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    let day: u32 = day.parse().ok()?;
    if year == 0 {
        return None;
    }
    let clock = normalize_clock_time(time)?;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let hours = clock[0..2].parse::<u32>().ok()?;
    let minutes = clock[3..5].parse::<u32>().ok()?;
    let seconds = clock[6..8].parse::<u32>().ok()?;
    let millis = clock[9..12].parse::<u32>().ok()?;
    date.and_hms_milli_opt(hours, minutes, seconds, millis)
}

/// Find the first actual daily occurrence strictly after `now`.
fn next_daily_target(
    time: &str,
    time_zone: &str,
    now: i64,
    after: Option<NaiveDate>,
) -> Option<String> {
    let zone = Zone::parse(time_zone).ok()?;
    let clock = normalize_clock_time(time)?;
    let mut date = match after {
        Some(date) => date,
        None => zone.local_of(now)?.date(),
    };
    for _ in 0..400 {
        date = date.checked_add_days(chrono::Days::new(1))?;
        let Some(local) = local_at(date, &clock) else {
            continue;
        };
        let Some(instant) = zone.resolve_local(local) else {
            continue;
        };
        if instant <= now {
            continue;
        }
        return instant::format_four_digit_year_instant(instant);
    }
    None
}

/// Find the first actual weekly occurrence strictly after `now`.
fn next_weekly_target(
    time: &str,
    time_zone: &str,
    weekdays: &[i64],
    now: i64,
    after: Option<NaiveDate>,
) -> Option<String> {
    let zone = Zone::parse(time_zone).ok()?;
    let clock = normalize_clock_time(time)?;
    let mut date = match after {
        Some(date) => date,
        None => zone.local_of(now)?.date(),
    };
    for _ in 0..400 {
        date = date.checked_add_days(chrono::Days::new(1))?;
        let weekday = i64::from(iso_weekday(date));
        if !weekdays.contains(&weekday) {
            continue;
        }
        let Some(local) = local_at(date, &clock) else {
            continue;
        };
        let Some(instant) = zone.resolve_local(local) else {
            continue;
        };
        if instant <= now {
            continue;
        }
        return instant::format_four_digit_year_instant(instant);
    }
    None
}

fn iso_weekday(date: NaiveDate) -> u32 {
    date.weekday().number_from_monday()
}

fn local_at(date: NaiveDate, clock: &str) -> Option<NaiveDateTime> {
    let hours = clock[0..2].parse::<u32>().ok()?;
    let minutes = clock[3..5].parse::<u32>().ok()?;
    let seconds = clock[6..8].parse::<u32>().ok()?;
    let millis = clock[9..12].parse::<u32>().ok()?;
    date.and_hms_milli_opt(hours, minutes, seconds, millis)
}

/// Render an instant in the authoritative zone of any timing kind; elapsed and
/// absolute rules use UTC.
#[must_use]
pub fn format_schedule_local_time(record: &ScheduleRecord, instant: &str) -> String {
    let epoch = four_digit_year_epoch(instant).unwrap_or(0);
    instant::format_zoned_second(epoch, &record.zone()).unwrap_or_else(|| instant.to_owned())
}

fn rrule_zone(rrule: &str) -> Zone {
    RRule::parse(rrule, false)
        .ok()
        .and_then(|rule| Zone::parse(rule.time_zone()).ok())
        .unwrap_or_else(Zone::utc)
}

/// Fixed model-facing origin line shared by one-shot and recurring reminder
/// delivery.
const SCHEDULED_MESSAGE_FRAMING: &str = "This is a scheduled message from the user";

/// Render the fixed model framing for one due reminder.
#[must_use]
pub fn render_reminder_framing(record: &ScheduleRecord) -> String {
    let id = json_string(record.id());
    let prompt = json_string(record.prompt());
    [
        "[SCHEDULE REMINDER]".to_owned(),
        SCHEDULED_MESSAGE_FRAMING.to_owned(),
        format!("schedule_id_json: {id}"),
        format!("occurrence_at: {}", record.scheduled_at()),
        format!("reminder_prompt_json: {prompt}"),
    ]
    .join("\n")
}

/// Render one recurring reminder batch in the supplied order.
#[must_use]
pub fn render_recurring_reminder_batch(reminders: &[(ScheduleRecord, String)]) -> String {
    let payload: Vec<Value> = reminders
        .iter()
        .map(|(record, occurrence)| {
            json!({
                "schedule_id": record.id(),
                "occurrence_at": occurrence,
                "reminder_prompt": record.prompt(),
            })
        })
        .collect();
    [
        "[SCHEDULE REMINDER BATCH]".to_owned(),
        SCHEDULED_MESSAGE_FRAMING.to_owned(),
        format!(
            "reminders_json: {}",
            serde_json::to_string(&payload).unwrap_or_else(|_| "[]".to_owned())
        ),
    ]
    .join("\n")
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}
