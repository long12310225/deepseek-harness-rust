//! Deployment configuration for the managed local SenseVoice recognizer.
//!
//! Ports `config.ts` with explicit defaults and the oracle's bounds, without
//! schemastery.

use serde::Serialize;
use serde_json::{Map, Value};

/// Largest accepted timer delay.
pub const MAX_TIMER_DELAY_MS: u64 = 2_147_483_647;

/// Weight precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Precision {
    /// INT8 weights: smallest first-use download and storage.
    Int8,
    /// FP32 weights.
    Fp32,
}

/// Local runtime, inference, and retention settings.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechConfig {
    /// Unique registration id.
    pub provider_id: String,
    /// Absolute directory for verified ONNX models.
    pub data_root: String,
    /// Existing model directory; omission downloads verified files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_directory: Option<String>,
    /// Existing Silero VAD ONNX file; omission downloads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vad_model_path: Option<String>,
    /// Weight precision.
    pub precision: Precision,
    /// Explicit model origin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_origin: Option<String>,
    /// Origins compared before each missing asset is downloaded.
    pub model_origins: Vec<String>,
    /// Deadline for concurrent HEAD probes.
    pub model_probe_timeout_ms: u64,
    /// CPU intra-operation threads.
    pub threads: u64,
    /// Maximum speech segment length.
    pub segment_seconds: f64,
    /// Silero speech probability threshold.
    pub vad_threshold: f64,
    /// Minimum retained speech duration.
    pub min_speech_seconds: f64,
    /// Silence separating two speech segments.
    pub min_silence_seconds: f64,
    /// Audio restored ahead of the first VAD segment.
    pub vad_onset_padding_seconds: f64,
    /// Maximum decoded WAV bytes.
    pub max_audio_bytes: u64,
    /// Deadline for runtime preparation and cold loading.
    pub prepare_timeout_ms: u64,
    /// Deadline for one inference after the worker is ready.
    pub inference_timeout_ms: u64,
    /// Idle period before stopping the worker; zero keeps it warm.
    pub idle_timeout_ms: u64,
    /// Maximum accepted running and waiting transcriptions.
    pub max_pending: u64,
    /// Managed process termination grace.
    pub grace_ms: u64,
    /// Maximum retained worker diagnostics.
    pub max_log_bytes: u64,
    /// Maximum transcript response bytes.
    pub max_response_bytes: u64,
    /// Minimum interval between intermediate progress notifications.
    pub progress_interval_ms: u64,
}

impl Default for SpeechConfig {
    fn default() -> Self {
        Self {
            provider_id: "sensevoice-local".to_owned(),
            data_root: String::new(),
            model_directory: None,
            vad_model_path: None,
            precision: Precision::Int8,
            model_origin: None,
            model_origins: vec![
                "https://huggingface.co".to_owned(),
                "https://hf-mirror.com".to_owned(),
            ],
            model_probe_timeout_ms: 3_000,
            threads: 2,
            segment_seconds: 30.0,
            vad_threshold: 0.5,
            min_speech_seconds: 0.25,
            min_silence_seconds: 0.5,
            vad_onset_padding_seconds: 0.3,
            max_audio_bytes: 4 * 1024 * 1024,
            prepare_timeout_ms: 3_600_000,
            inference_timeout_ms: 120_000,
            idle_timeout_ms: 300_000,
            max_pending: 4,
            grace_ms: 1_000,
            max_log_bytes: 64 * 1024,
            max_response_bytes: 128 * 1024,
            progress_interval_ms: 100,
        }
    }
}

/// A configuration refusal.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {message}")]
pub struct SpeechConfigError {
    /// JSON path of the offending value.
    pub path: String,
    /// Violated rule.
    pub message: String,
}

impl SpeechConfigError {
    fn new(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
        }
    }
}

impl SpeechConfig {
    /// Parse and validate one JSON configuration object.
    ///
    /// # Errors
    ///
    /// The first violated default, required value, type, choice, or bound.
    pub fn from_value(value: &Value) -> Result<Self, SpeechConfigError> {
        let object = value
            .as_object()
            .ok_or_else(|| SpeechConfigError::new("$", "must be an object"))?;
        let mut config = Self::default();
        config.provider_id = string(object, "providerId", &config.provider_id)?;
        config.data_root = required_string(object, "dataRoot")?;
        config.model_directory = optional_string(object, "modelDirectory")?;
        config.vad_model_path = optional_string(object, "vadModelPath")?;
        config.precision = match object.get("precision") {
            None => Precision::Int8,
            Some(Value::String(value)) if value == "int8" => Precision::Int8,
            Some(Value::String(value)) if value == "fp32" => Precision::Fp32,
            Some(_) => {
                return Err(SpeechConfigError::new(
                    "$.precision",
                    "must be int8 or fp32",
                ));
            }
        };
        config.model_origin = match object.get("modelOrigin") {
            None | Some(Value::Null) => None,
            Some(value) => Some(origin(value, "$.modelOrigin")?),
        };
        if let Some(value) = object.get("modelOrigins") {
            let Value::Array(values) = value else {
                return Err(SpeechConfigError::new(
                    "$.modelOrigins",
                    "must be an array of origins",
                ));
            };
            if values.is_empty() {
                return Err(SpeechConfigError::new(
                    "$.modelOrigins",
                    "must contain at least one origin",
                ));
            }
            config.model_origins = values
                .iter()
                .enumerate()
                .map(|(index, value)| origin(value, &format!("$.modelOrigins[{index}]")))
                .collect::<Result<_, _>>()?;
        }
        config.model_probe_timeout_ms = natural(
            object,
            "modelProbeTimeoutMs",
            config.model_probe_timeout_ms,
            1,
            MAX_TIMER_DELAY_MS,
        )?;
        config.threads = natural(object, "threads", config.threads, 1, u64::MAX)?;
        config.segment_seconds =
            number(object, "segmentSeconds", config.segment_seconds, 1.0, 120.0)?;
        config.vad_threshold = number(object, "vadThreshold", config.vad_threshold, 0.0, 1.0)?;
        config.min_speech_seconds = number(
            object,
            "minSpeechSeconds",
            config.min_speech_seconds,
            0.0,
            f64::MAX,
        )?;
        config.min_silence_seconds = number(
            object,
            "minSilenceSeconds",
            config.min_silence_seconds,
            0.01,
            f64::MAX,
        )?;
        config.vad_onset_padding_seconds = number(
            object,
            "vadOnsetPaddingSeconds",
            config.vad_onset_padding_seconds,
            0.0,
            1.0,
        )?;
        config.max_audio_bytes = natural(
            object,
            "maxAudioBytes",
            config.max_audio_bytes,
            46,
            u64::MAX,
        )?;
        config.prepare_timeout_ms = natural(
            object,
            "prepareTimeoutMs",
            config.prepare_timeout_ms,
            1,
            MAX_TIMER_DELAY_MS,
        )?;
        config.inference_timeout_ms = natural(
            object,
            "inferenceTimeoutMs",
            config.inference_timeout_ms,
            1,
            MAX_TIMER_DELAY_MS,
        )?;
        config.idle_timeout_ms = natural(
            object,
            "idleTimeoutMs",
            config.idle_timeout_ms,
            0,
            MAX_TIMER_DELAY_MS,
        )?;
        config.max_pending = natural(object, "maxPending", config.max_pending, 1, u64::MAX)?;
        config.grace_ms = natural(object, "graceMs", config.grace_ms, 1, MAX_TIMER_DELAY_MS)?;
        config.max_log_bytes = natural(object, "maxLogBytes", config.max_log_bytes, 1, u64::MAX)?;
        config.max_response_bytes = natural(
            object,
            "maxResponseBytes",
            config.max_response_bytes,
            1,
            u64::MAX,
        )?;
        config.progress_interval_ms = natural(
            object,
            "progressIntervalMs",
            config.progress_interval_ms,
            1,
            MAX_TIMER_DELAY_MS,
        )?;
        Ok(config)
    }
}

fn string(
    object: &Map<String, Value>,
    key: &str,
    default: &str,
) -> Result<String, SpeechConfigError> {
    match object.get(key) {
        None => Ok(default.to_owned()),
        Some(Value::String(value)) if !value.is_empty() => Ok(value.clone()),
        Some(_) => Err(SpeechConfigError::new(
            &format!("$.{key}"),
            "must be a non-empty string",
        )),
    }
}

fn required_string(object: &Map<String, Value>, key: &str) -> Result<String, SpeechConfigError> {
    match object.get(key) {
        Some(Value::String(value)) if !value.is_empty() => Ok(value.clone()),
        Some(_) => Err(SpeechConfigError::new(
            &format!("$.{key}"),
            "must be a non-empty string",
        )),
        None => Err(SpeechConfigError::new(&format!("$.{key}"), "is required")),
    }
}

fn optional_string(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, SpeechConfigError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() => Ok(Some(value.clone())),
        Some(_) => Err(SpeechConfigError::new(
            &format!("$.{key}"),
            "must be a non-empty string",
        )),
    }
}

fn origin(value: &Value, path: &str) -> Result<String, SpeechConfigError> {
    let Some(origin) = value.as_str() else {
        return Err(SpeechConfigError::new(path, "must be an origin string"));
    };
    if !valid_origin(origin) {
        return Err(SpeechConfigError::new(
            path,
            "must be an http(s) origin without a path, query, fragment, or credentials",
        ));
    }
    Ok(origin.to_owned())
}

fn valid_origin(origin: &str) -> bool {
    let Some(rest) = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
    else {
        return false;
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    !rest.is_empty()
        && rest
            .bytes()
            .all(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b'/' | b'?' | b'#' | b'@'))
}

fn natural(
    object: &Map<String, Value>,
    key: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, SpeechConfigError> {
    let path = format!("$.{key}");
    let value = match object.get(key) {
        None => return Ok(default),
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| SpeechConfigError::new(&path, "must be a natural number"))?,
        Some(_) => return Err(SpeechConfigError::new(&path, "must be a natural number")),
    };
    if value < min {
        return Err(SpeechConfigError::new(
            &path,
            format!("must be at least {min}"),
        ));
    }
    if value > max {
        return Err(SpeechConfigError::new(
            &path,
            format!("must be at most {max}"),
        ));
    }
    Ok(value)
}

fn number(
    object: &Map<String, Value>,
    key: &str,
    default: f64,
    min: f64,
    max: f64,
) -> Result<f64, SpeechConfigError> {
    let path = format!("$.{key}");
    let value = match object.get(key) {
        None => return Ok(default),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| SpeechConfigError::new(&path, "must be a number"))?,
        Some(_) => return Err(SpeechConfigError::new(&path, "must be a number")),
    };
    if value < min {
        return Err(SpeechConfigError::new(
            &path,
            format!("must be at least {min}"),
        ));
    }
    if value > max {
        return Err(SpeechConfigError::new(
            &path,
            format!("must be at most {max}"),
        ));
    }
    Ok(value)
}
