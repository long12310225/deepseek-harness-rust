use super::*;

fn classified(code: &str) -> DownloadFailure {
    let cause = DownloadErrorInfo::new("Error", "private details").with_code(code);
    classify_download_failure(
        &DownloadErrorInfo::new("TypeError", "fetch failed").with_cause(
            DownloadErrorInfo::new("AggregateError", "attempts")
                .with_aggregate(vec![DownloadErrorInfo::new("Error", "unknown"), cause]),
        ),
    )
}

#[test]
fn classifies_nested_native_codes() {
    for (code, reason) in [
        ("ENOTFOUND", DownloadFailureReason::Dns),
        ("EAI_AGAIN", DownloadFailureReason::Dns),
        ("ETIMEDOUT", DownloadFailureReason::Timeout),
        ("UND_ERR_CONNECT_TIMEOUT", DownloadFailureReason::Timeout),
        ("CERT_HAS_EXPIRED", DownloadFailureReason::Certificate),
        (
            "SELF_SIGNED_CERT_IN_CHAIN",
            DownloadFailureReason::Certificate,
        ),
        ("ENOSPC", DownloadFailureReason::Storage),
        ("EACCES", DownloadFailureReason::Storage),
        ("ECONNREFUSED", DownloadFailureReason::Network),
        ("UND_ERR_SOCKET", DownloadFailureReason::Network),
    ] {
        assert_eq!(
            classified(code),
            DownloadFailure {
                reason,
                code: Some(code.to_owned()),
            },
            "{code}"
        );
    }
}

#[test]
fn recognizes_deadlines_and_falls_back_to_generic_classifications() {
    let mut timeout = DownloadErrorInfo::new("Error", "deadline");
    timeout.timeout = true;
    assert_eq!(
        classify_download_failure(&timeout),
        DownloadFailure {
            reason: DownloadFailureReason::Timeout,
            code: None,
        }
    );
    assert_eq!(
        classify_download_failure(&DownloadErrorInfo::new("TimeoutError", "expired")),
        DownloadFailure {
            reason: DownloadFailureReason::Timeout,
            code: None,
        }
    );
    assert_eq!(
        classify_download_failure(&DownloadErrorInfo::new("TypeError", "fetch failed")),
        DownloadFailure {
            reason: DownloadFailureReason::Network,
            code: None,
        }
    );
    assert_eq!(
        classify_download_failure(
            &DownloadErrorInfo::new("Error", "unknown").with_code("PRIVATE_DATA")
        ),
        DownloadFailure {
            reason: DownloadFailureReason::Unknown,
            code: None,
        }
    );
    assert_eq!(
        classify_download_failure(&DownloadErrorInfo::default()),
        DownloadFailure {
            reason: DownloadFailureReason::Unknown,
            code: None,
        }
    );
}

#[test]
fn renders_safe_download_diagnostics() {
    let classified = DownloadFailure {
        reason: DownloadFailureReason::Network,
        code: Some("ECONNREFUSED".to_owned()),
    };
    assert_eq!(
        download_error_message(
            "model.onnx",
            "https://origin/owner/model",
            &classified,
            Some(503)
        ),
        "Unable to prepare model.onnx from https://origin/owner/model: network (ECONNREFUSED) (HTTP 503)"
    );
    let error = SpeechDownloadError::new(
        "tokens.txt",
        "https://origin",
        DownloadFailure {
            reason: DownloadFailureReason::Timeout,
            code: None,
        },
        None,
    );
    assert_eq!(
        error.to_string(),
        "Unable to prepare tokens.txt from https://origin: timeout"
    );
    assert_eq!(error.download.reason, DownloadFailureReason::Timeout);
}

use crate::config::{MAX_TIMER_DELAY_MS, Precision, SpeechConfig};
use serde_json::json;

#[test]
fn fills_every_default_from_a_minimal_configuration() {
    let config = SpeechConfig::from_value(&json!({"dataRoot": "/models"})).expect("config");
    assert_eq!(config.provider_id, "sensevoice-local");
    assert_eq!(config.data_root, "/models");
    assert_eq!(config.precision, Precision::Int8);
    assert_eq!(
        config.model_origins,
        vec!["https://huggingface.co", "https://hf-mirror.com"]
    );
    assert_eq!(config.model_probe_timeout_ms, 3000);
    assert_eq!(config.threads, 2);
    assert_eq!(config.segment_seconds, 30.0);
    assert_eq!(config.vad_threshold, 0.5);
    assert_eq!(config.min_speech_seconds, 0.25);
    assert_eq!(config.min_silence_seconds, 0.5);
    assert_eq!(config.vad_onset_padding_seconds, 0.3);
    assert_eq!(config.max_audio_bytes, 4 * 1024 * 1024);
    assert_eq!(config.prepare_timeout_ms, 3_600_000);
    assert_eq!(config.inference_timeout_ms, 120_000);
    assert_eq!(config.idle_timeout_ms, 300_000);
    assert_eq!(config.max_pending, 4);
    assert_eq!(config.grace_ms, 1000);
    assert_eq!(config.max_log_bytes, 64 * 1024);
    assert_eq!(config.max_response_bytes, 128 * 1024);
    assert_eq!(config.progress_interval_ms, 100);
}

#[test]
fn accepts_explicit_values_and_ignores_unknown_members() {
    let config = SpeechConfig::from_value(&json!({
        "providerId": "local",
        "dataRoot": "/data",
        "modelDirectory": "/data/model",
        "vadModelPath": "/data/vad.onnx",
        "precision": "fp32",
        "modelOrigin": "https://private.example/",
        "modelOrigins": ["https://one.example", "https://two.example/"],
        "modelProbeTimeoutMs": 10,
        "threads": 8,
        "segmentSeconds": 12.5,
        "vadThreshold": 0.7,
        "minSpeechSeconds": 0.0,
        "minSilenceSeconds": 0.01,
        "vadOnsetPaddingSeconds": 1.0,
        "maxAudioBytes": 46,
        "prepareTimeoutMs": MAX_TIMER_DELAY_MS,
        "inferenceTimeoutMs": 1,
        "idleTimeoutMs": 0,
        "maxPending": 1,
        "graceMs": 1,
        "maxLogBytes": 1,
        "maxResponseBytes": 1,
        "progressIntervalMs": 1,
        "unknown": {"ignored": true},
    }))
    .expect("config");
    assert_eq!(config.provider_id, "local");
    assert_eq!(config.model_directory.as_deref(), Some("/data/model"));
    assert_eq!(config.vad_model_path.as_deref(), Some("/data/vad.onnx"));
    assert_eq!(config.precision, Precision::Fp32);
    assert_eq!(
        config.model_origin.as_deref(),
        Some("https://private.example/")
    );
    assert_eq!(
        config.model_origins,
        vec!["https://one.example", "https://two.example/"]
    );
    assert_eq!(config.threads, 8);
    assert_eq!(config.segment_seconds, 12.5);
    assert_eq!(config.min_speech_seconds, 0.0);
    assert_eq!(config.min_silence_seconds, 0.01);
    assert_eq!(config.vad_onset_padding_seconds, 1.0);
    assert_eq!(config.max_audio_bytes, 46);
    assert_eq!(config.idle_timeout_ms, 0);
}

#[test]
fn rejects_missing_required_values_and_malformed_choices() {
    for (value, path) in [
        (json!({}), "$.dataRoot"),
        (json!({"dataRoot": ""}), "$.dataRoot"),
        (json!({"dataRoot": "/x", "providerId": ""}), "$.providerId"),
        (
            json!({"dataRoot": "/x", "precision": "bf16"}),
            "$.precision",
        ),
        (
            json!({"dataRoot": "/x", "modelOrigin": "ftp://x"}),
            "$.modelOrigin",
        ),
        (
            json!({"dataRoot": "/x", "modelOrigins": []}),
            "$.modelOrigins",
        ),
        (
            json!({"dataRoot": "/x", "modelOrigins": ["https://x/path"]}),
            "$.modelOrigins[0]",
        ),
        (json!([]), "$"),
    ] {
        let error = SpeechConfig::from_value(&value).expect_err("rejected");
        assert_eq!(error.path, path, "{value}");
    }
}

#[test]
fn rejects_out_of_range_and_non_integer_values() {
    for (key, value) in [
        ("modelProbeTimeoutMs", json!(0)),
        ("modelProbeTimeoutMs", json!(MAX_TIMER_DELAY_MS + 1)),
        ("modelProbeTimeoutMs", json!(1.5)),
        ("threads", json!(0)),
        ("segmentSeconds", json!(0.5)),
        ("segmentSeconds", json!(121)),
        ("vadThreshold", json!(-0.1)),
        ("vadThreshold", json!(1.1)),
        ("minSilenceSeconds", json!(0.0)),
        ("vadOnsetPaddingSeconds", json!(1.1)),
        ("maxAudioBytes", json!(45)),
        ("prepareTimeoutMs", json!(0)),
        ("idleTimeoutMs", json!(MAX_TIMER_DELAY_MS + 1)),
        ("maxPending", json!(0)),
        ("graceMs", json!(0)),
        ("maxLogBytes", json!(0)),
    ] {
        let value = json!({"dataRoot": "/x", key: value});
        assert!(
            SpeechConfig::from_value(&value).is_err(),
            "{key} {}",
            value[key]
        );
    }
}

use crate::model_sources::{ModelProber, ModelSourceError, order_model_sources};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Outcome {
    ok: bool,
    delay_ms: u64,
}

type SharedLog = Arc<Mutex<Vec<String>>>;

struct FakeProber {
    outcomes: BTreeMap<String, Outcome>,
    calls: SharedLog,
    cancelled: SharedLog,
}

#[async_trait]
impl ModelProber for FakeProber {
    async fn probe(
        &self,
        url: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Result<bool, String> {
        self.calls.lock().expect("calls").push(url.to_owned());
        let outcome = self.outcomes.get(url).cloned().unwrap_or(Outcome {
            ok: false,
            delay_ms: 0,
        });
        let sleep = tokio::time::sleep(Duration::from_millis(outcome.delay_ms));
        match cancellation {
            Some(token) => tokio::select! {
                biased;
                () = token.cancelled() => {
                    self.cancelled.lock().expect("cancelled").push(url.to_owned());
                    Err("cancelled".to_owned())
                }
                () = sleep => Ok(outcome.ok),
            },
            None => {
                sleep.await;
                Ok(outcome.ok)
            }
        }
    }
}

fn fake(outcomes: &[(&str, bool, u64)]) -> (FakeProber, SharedLog, SharedLog) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let cancelled = Arc::new(Mutex::new(Vec::new()));
    let prober = FakeProber {
        outcomes: outcomes
            .iter()
            .map(|(url, ok, delay)| {
                (
                    (*url).to_owned(),
                    Outcome {
                        ok: *ok,
                        delay_ms: *delay,
                    },
                )
            })
            .collect(),
        calls: Arc::clone(&calls),
        cancelled: Arc::clone(&cancelled),
    };
    (prober, calls, cancelled)
}

const PATH: &str = "/owner/model/resolve/pinned/model.onnx";
const ONE: &str = "https://huggingface.co";
const TWO: &str = "https://hf-mirror.com";

#[tokio::test]
async fn prefers_the_first_successful_response() {
    let one = format!("{ONE}{PATH}");
    let two = format!("{TWO}{PATH}");
    let (prober, _calls, cancelled) = fake(&[(&one, true, 5), (&two, true, 30)]);
    assert_eq!(
        order_model_sources(
            &prober,
            &format!("{ONE}{PATH}"),
            &[ONE.to_owned(), TWO.to_owned()],
            500,
            None,
        )
        .await
        .expect("order"),
        vec![one.clone(), two.clone()]
    );
    assert!(cancelled.lock().expect("cancelled").is_empty());
    let (prober, _calls, _) = fake(&[(&one, true, 30), (&two, true, 5)]);
    assert_eq!(
        order_model_sources(
            &prober,
            &format!("{ONE}{PATH}"),
            &[ONE.to_owned(), TWO.to_owned()],
            500,
            None
        )
        .await
        .expect("order"),
        vec![two.clone(), one.clone()]
    );
}

#[tokio::test]
async fn ignores_http_errors_and_preserves_order_when_every_probe_fails() {
    let one = format!("{ONE}{PATH}");
    let two = format!("{TWO}{PATH}");
    let (prober, _calls, _) = fake(&[(&one, false, 0), (&two, true, 0)]);
    assert_eq!(
        order_model_sources(
            &prober,
            &format!("{ONE}{PATH}"),
            &[ONE.to_owned(), TWO.to_owned()],
            500,
            None
        )
        .await
        .expect("order"),
        vec![two.clone(), one.clone()]
    );
    let (prober, _calls, _) = fake(&[(&one, false, 0), (&two, false, 0)]);
    assert_eq!(
        order_model_sources(
            &prober,
            &format!("{ONE}{PATH}"),
            &[ONE.to_owned(), TWO.to_owned()],
            500,
            None
        )
        .await
        .expect("order"),
        vec![format!("{ONE}{PATH}"), format!("{TWO}{PATH}")]
    );
}

#[tokio::test]
async fn bounds_probes_without_cancelling_the_caller() {
    let (prober, _calls, cancelled) = fake(&[
        (&format!("{ONE}{PATH}"), true, 100),
        (&format!("{TWO}{PATH}"), true, 100),
    ]);
    let caller = CancellationToken::new();
    let result = order_model_sources(
        &prober,
        &format!("{ONE}{PATH}"),
        &[ONE.to_owned(), TWO.to_owned()],
        10,
        Some(&caller),
    )
    .await
    .expect("order");
    assert_eq!(result, vec![format!("{ONE}{PATH}"), format!("{TWO}{PATH}")]);
    assert_eq!(cancelled.lock().expect("cancelled").len(), 2);
    assert!(!caller.is_cancelled());
}

#[tokio::test]
async fn rejects_caller_cancellation_after_joining_probes() {
    let (prober, _calls, cancelled) = fake(&[
        (&format!("{ONE}{PATH}"), true, 100),
        (&format!("{TWO}{PATH}"), true, 100),
    ]);
    let caller = CancellationToken::new();
    let cancel = {
        let caller = caller.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            caller.cancel();
        })
    };
    let error = order_model_sources(
        &prober,
        &format!("{ONE}{PATH}"),
        &[ONE.to_owned(), TWO.to_owned()],
        1000,
        Some(&caller),
    )
    .await
    .expect_err("cancelled");
    assert_eq!(error, ModelSourceError::Cancelled);
    cancel.await.expect("cancel");
    assert_eq!(cancelled.lock().expect("cancelled").len(), 2);
}

#[tokio::test]
async fn a_single_deduplicated_origin_needs_no_probe_and_invalid_urls_are_refused() {
    let (prober, calls, _) = fake(&[]);
    assert_eq!(
        order_model_sources(
            &prober,
            &format!("{ONE}{PATH}"),
            &[
                "https://private.example".to_owned(),
                "https://private.example/".to_owned()
            ],
            50,
            None,
        )
        .await
        .expect("single"),
        vec![format!("https://private.example{PATH}")]
    );
    assert!(calls.lock().expect("calls").is_empty());
    let token = CancellationToken::new();
    token.cancel();
    assert_eq!(
        order_model_sources(&prober, "not a url", &[], 50, Some(&token))
            .await
            .expect_err("cancelled"),
        ModelSourceError::Cancelled
    );
}

use crate::input::{LANGS, SpeechInputError, validate_input};
use crate::wave::{WaveError, validate_wave};

fn wave() -> Vec<u8> {
    let mut bytes = vec![0u8; 44 + 32_000];
    let length = bytes.len() as u32;
    bytes[0..4].copy_from_slice(b"RIFF");
    bytes[4..8].copy_from_slice(&(length - 8).to_le_bytes());
    bytes[8..12].copy_from_slice(b"WAVE");
    bytes[12..16].copy_from_slice(b"fmt ");
    bytes[16..20].copy_from_slice(&16u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&1u16.to_le_bytes());
    bytes[22..24].copy_from_slice(&1u16.to_le_bytes());
    bytes[24..28].copy_from_slice(&16_000u32.to_le_bytes());
    bytes[28..32].copy_from_slice(&32_000u32.to_le_bytes());
    bytes[32..34].copy_from_slice(&2u16.to_le_bytes());
    bytes[34..36].copy_from_slice(&16u16.to_le_bytes());
    bytes[36..40].copy_from_slice(b"data");
    bytes[40..44].copy_from_slice(&32_000u32.to_le_bytes());
    bytes
}

#[test]
fn accepts_complete_audio_and_refuses_duration_beyond_the_limit() {
    assert_eq!(validate_wave(&wave(), 1.0).expect("one second"), 1.0);
    assert_eq!(validate_wave(&wave(), 0.9), Err(WaveError::TooLong(0.9)));
}

#[test]
fn rejects_each_inconsistent_riff_field_and_truncated_recordings() {
    assert_eq!(validate_wave(&[], 2.0), Err(WaveError::NotCanonical));
    for offset in [0, 8, 12, 16, 20, 22, 24, 28, 32, 34, 36, 4, 40] {
        let mut bytes = wave();
        bytes[offset] ^= 1;
        assert_eq!(
            validate_wave(&bytes, 2.0),
            Err(WaveError::NotCanonical),
            "offset {offset}"
        );
    }
    let mut odd = wave();
    odd.push(0);
    let length = odd.len() as u32;
    odd[4..8].copy_from_slice(&(length - 8).to_le_bytes());
    odd[40..44].copy_from_slice(&(length - 44).to_le_bytes());
    assert_eq!(validate_wave(&odd, 2.0), Err(WaveError::NotCanonical));
}

#[test]
fn validates_language_bytes_and_wav_before_inference() {
    assert_eq!(validate_input(&wave(), "zh", 64_000).expect("valid"), 1.0);
    for language in LANGS {
        assert!(
            validate_input(&wave(), language, 64_000).is_ok(),
            "{language}"
        );
    }
    assert_eq!(
        validate_input(&wave(), "fr", 64_000),
        Err(SpeechInputError(
            "Unsupported SenseVoice language".to_owned()
        ))
    );
    assert_eq!(
        validate_input(&wave(), "zh", 45),
        Err(SpeechInputError(
            "Speech audio exceeds the worker byte limit".to_owned()
        ))
    );
    assert_eq!(
        validate_input(&[], "zh", 64_000),
        Err(SpeechInputError("Invalid speech WAV".to_owned()))
    );
}

use crate::runtime::{
    Asset, RuntimeError, RuntimeLock, inspect_runtime, inspect_runtime_with_lock, matches_asset,
    resolve_runtime_for, verify_runtime,
};
use sha2::{Digest, Sha256};
use std::path::Path;

fn asset(name: &str, bytes: &[u8]) -> Asset {
    Asset {
        name: name.to_owned(),
        url: format!("https://origin/{name}"),
        sha256: Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        bytes: bytes.len() as u64,
    }
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(path, bytes).expect("write");
}

fn lock(model: &[u8], tokens: &[u8], vad: &[u8]) -> RuntimeLock {
    RuntimeLock {
        models: BTreeMap::from([("int8".to_owned(), asset("model.int8.onnx", model))]),
        tokens: asset("tokens.txt", tokens),
        vad: asset("silero_vad.onnx", vad),
    }
}

#[test]
fn matches_size_and_hash_and_reports_non_files() {
    let temp = tempfile::tempdir().expect("temp");
    let path = temp.path().join("model.onnx");
    std::fs::write(&path, b"hello").expect("write");
    let expected = asset("model.onnx", b"hello");
    assert!(matches_asset(&path, &expected).expect("match"));
    assert!(!matches_asset(temp.path().join("missing").as_path(), &expected).expect("missing"));
    std::fs::write(&path, b"HELLO").expect("corrupt");
    assert!(!matches_asset(&path, &expected).expect("corrupt"));
    assert!(!matches_asset(&path, &asset("x", b"hello!")).expect("size"));
    assert!(matches!(
        matches_asset(temp.path(), &expected),
        Err(RuntimeError::NotRegularFile(_))
    ));
}

#[test]
fn resolves_precision_offline_paths_and_platforms() {
    let temp = tempfile::tempdir().expect("temp");
    let config = SpeechConfig {
        data_root: temp.path().to_string_lossy().into_owned(),
        ..SpeechConfig::default()
    };
    let (_, root, paths) = resolve_runtime_for(&config, "linux", "x64").expect("resolve");
    assert_eq!(root, temp.path().join("models/sensevoice-onnx"));
    assert_eq!(paths.model, root.join("model.int8.onnx"));
    assert_eq!(paths.tokens, root.join("tokens.txt"));
    assert_eq!(paths.vad, temp.path().join("models/silero/silero_vad.onnx"));
    let fp32 = SpeechConfig {
        precision: Precision::Fp32,
        ..config.clone()
    };
    let (_, root, paths) = resolve_runtime_for(&fp32, "darwin", "arm64").expect("resolve");
    assert_eq!(paths.model, root.join("model.onnx"));
    let offline = SpeechConfig {
        model_directory: Some("/models".to_owned()),
        vad_model_path: Some("/vad.onnx".to_owned()),
        ..config.clone()
    };
    let (_, _, paths) = resolve_runtime_for(&offline, "win32", "x64").expect("resolve");
    assert_eq!(paths.model, std::path::Path::new("/models/model.int8.onnx"));
    assert_eq!(paths.vad, std::path::Path::new("/vad.onnx"));
    assert_eq!(
        resolve_runtime_for(&config, "linux", "ia32")
            .expect_err("unsupported")
            .to_string(),
        "Local speech is unavailable for linux-ia32"
    );
}

#[test]
fn inspects_cached_models_with_a_supplied_manifest() {
    let temp = tempfile::tempdir().expect("temp");
    let config = SpeechConfig {
        data_root: temp.path().to_string_lossy().into_owned(),
        ..SpeechConfig::default()
    };
    let model_root = temp.path().join("models/sensevoice-onnx");
    let vad_root = temp.path().join("models/silero");
    write(&model_root.join("model.int8.onnx"), b"model");
    write(&model_root.join("tokens.txt"), b"tokens");
    write(&vad_root.join("silero_vad.onnx"), b"vad");
    let lock = lock(b"model", b"tokens", b"vad");
    let (_, _, paths) = resolve_runtime_for(&config, "linux", "x64").expect("resolve");
    assert!(verify_runtime(&config, &paths, &lock).expect("verify"));
    assert_eq!(
        inspect_runtime_with_lock(&config, &lock).expect("inspect"),
        Some(paths)
    );

    std::fs::write(model_root.join("model.int8.onnx"), b"modem").expect("corrupt");
    assert_eq!(
        inspect_runtime_with_lock(&config, &lock).expect("inspect"),
        None
    );
    std::fs::remove_file(vad_root.join("silero_vad.onnx")).expect("remove");
    assert_eq!(
        inspect_runtime_with_lock(&config, &lock).expect("inspect"),
        None
    );
    assert_eq!(inspect_runtime(&config).expect("inspect"), None);
}

#[test]
fn offline_paths_skip_managed_verification() {
    let temp = tempfile::tempdir().expect("temp");
    let models = temp.path().join("models");
    let vad = temp.path().join("vad.onnx");
    write(&models.join("model.int8.onnx"), b"unverified model");
    write(&models.join("tokens.txt"), b"unverified tokens");
    write(&vad, b"unverified vad");
    let config = SpeechConfig {
        data_root: temp.path().to_string_lossy().into_owned(),
        model_directory: Some(models.to_string_lossy().into_owned()),
        vad_model_path: Some(vad.to_string_lossy().into_owned()),
        ..SpeechConfig::default()
    };
    let lock = lock(b"other model", b"other tokens", b"other vad");
    assert!(
        inspect_runtime_with_lock(&config, &lock)
            .expect("inspect")
            .is_some()
    );
}

use crate::runtime::{AssetDownloader, AssetFetchError, DownloadError, download_asset};
use std::sync::Mutex as StdMutex;

struct FakeDownloader {
    chunks: Vec<Vec<u8>>,
    final_url: String,
    error: Option<AssetFetchError>,
    calls: StdMutex<usize>,
}

impl FakeDownloader {
    fn success(chunks: &[&[u8]]) -> Self {
        Self {
            chunks: chunks.iter().map(|chunk| chunk.to_vec()).collect(),
            final_url: "https://origin/model.onnx".to_owned(),
            error: None,
            calls: StdMutex::new(0),
        }
    }

    fn failing(error: AssetFetchError) -> Self {
        Self {
            chunks: Vec::new(),
            final_url: String::new(),
            error: Some(error),
            calls: StdMutex::new(0),
        }
    }

    fn calls(&self) -> usize {
        *self.calls.lock().expect("calls")
    }
}

impl AssetDownloader for FakeDownloader {
    fn download<'a>(
        &'a self,
        _url: &'a str,
        _cancellation: Option<&'a CancellationToken>,
        sink: &'a mut (dyn FnMut(&[u8]) -> Result<(), crate::runtime::SinkError> + Send),
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<String, AssetFetchError>> + Send + 'a>,
    > {
        Box::pin(async move {
            *self.calls.lock().expect("calls") += 1;
            if let Some(error) = &self.error {
                return Err(error.clone());
            }
            for chunk in &self.chunks {
                sink(chunk).map_err(AssetFetchError::sink)?;
            }
            Ok(self.final_url.clone())
        })
    }
}

fn temporary_parts(root: &Path) -> Vec<String> {
    std::fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".part"))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn streams_verifies_and_publishes_with_progress() {
    let temp = tempfile::tempdir().expect("temp");
    let asset = asset("model.onnx", b"hello");
    let downloader = FakeDownloader::success(&[b"he", b"llo"]);
    let mut progress = Vec::new();
    let destination = download_asset(
        &downloader,
        &asset,
        temp.path(),
        None,
        &mut |completed, total| progress.push((completed, total)),
    )
    .await
    .expect("download");
    assert_eq!(std::fs::read(&destination).expect("read"), b"hello");
    assert_eq!(downloader.calls(), 1);
    assert_eq!(progress, vec![(2, 5), (5, 5)]);
    assert!(temporary_parts(temp.path()).is_empty());
}

#[tokio::test]
async fn reuses_an_already_verified_destination_without_downloading() {
    let temp = tempfile::tempdir().expect("temp");
    let asset = asset("model.onnx", b"hello");
    std::fs::write(temp.path().join(&asset.name), b"hello").expect("write");
    let downloader = FakeDownloader::success(&[b"hello"]);
    let destination = download_asset(&downloader, &asset, temp.path(), None, &mut |_, _| {})
        .await
        .expect("download");
    assert_eq!(destination, temp.path().join(&asset.name));
    assert_eq!(downloader.calls(), 0);
}

#[tokio::test]
async fn refuses_mismatched_or_oversized_bodies_and_cleans_partials() {
    let temp = tempfile::tempdir().expect("temp");
    let asset = asset("model.onnx", b"hello");
    let downloader = FakeDownloader::success(&[b"hellp"]);
    let error = download_asset(&downloader, &asset, temp.path(), None, &mut |_, _| {})
        .await
        .expect_err("integrity");
    let DownloadError::Download(error) = error else {
        panic!("unexpected {error:?}");
    };
    assert_eq!(
        error.download.reason,
        crate::download_error::DownloadFailureReason::Integrity
    );
    assert!(!temp.path().join(&asset.name).exists());
    assert!(temporary_parts(temp.path()).is_empty());

    let downloader = FakeDownloader::success(&[b"hello!"]);
    let error = download_asset(&downloader, &asset, temp.path(), None, &mut |_, _| {})
        .await
        .expect_err("oversized");
    assert!(matches!(
        error,
        DownloadError::Download(ref error)
            if error.download.reason == crate::download_error::DownloadFailureReason::Integrity
    ));
    assert!(temporary_parts(temp.path()).is_empty());
}

#[tokio::test]
async fn reports_http_and_transport_failures_with_safe_sources() {
    let temp = tempfile::tempdir().expect("temp");
    let asset = asset("model.onnx", b"hello");
    let mut failure = AssetFetchError::http(503);
    failure.final_url = Some("https://mirror.example/model.onnx".to_owned());
    let error = download_asset(
        &FakeDownloader::failing(failure),
        &asset,
        temp.path(),
        None,
        &mut |_, _| {},
    )
    .await
    .expect_err("http");
    let DownloadError::Download(error) = error else {
        panic!("unexpected {error:?}");
    };
    assert_eq!(
        error.download.reason,
        crate::download_error::DownloadFailureReason::Http
    );
    assert!(error.to_string().contains("https://mirror.example"));
    assert!(error.to_string().contains("(HTTP 503)"));
    assert!(temporary_parts(temp.path()).is_empty());

    let transport = AssetFetchError::transport(
        crate::download_error::DownloadErrorInfo::new("Error", "private").with_code("ECONNREFUSED"),
    );
    let error = download_asset(
        &FakeDownloader::failing(transport),
        &asset,
        temp.path(),
        None,
        &mut |_, _| {},
    )
    .await
    .expect_err("transport");
    let DownloadError::Download(error) = error else {
        panic!("unexpected {error:?}");
    };
    assert_eq!(
        error.download.reason,
        crate::download_error::DownloadFailureReason::Network
    );
    assert_eq!(error.download.code.as_deref(), Some("ECONNREFUSED"));
}

#[tokio::test]
async fn propagates_caller_cancellation() {
    let temp = tempfile::tempdir().expect("temp");
    let asset = asset("model.onnx", b"hello");
    let token = CancellationToken::new();
    token.cancel();
    let error = download_asset(
        &FakeDownloader::success(&[b"hello"]),
        &asset,
        temp.path(),
        Some(&token),
        &mut |_, _| {},
    )
    .await
    .expect_err("cancelled");
    assert!(matches!(error, DownloadError::Cancelled));
}

use crate::runtime::{
    PreparationState, PrepareError, PreparePhase, PrepareStep, prepare_runtime_with_lock,
};
use std::future::Future;
use std::pin::Pin;

struct KeyedDownloader {
    bodies: BTreeMap<String, Vec<u8>>,
    calls: StdMutex<Vec<String>>,
}

impl KeyedDownloader {
    fn new(bodies: &[(&str, &[u8])]) -> Self {
        Self {
            bodies: bodies
                .iter()
                .map(|(url, body)| ((*url).to_owned(), body.to_vec()))
                .collect(),
            calls: StdMutex::new(Vec::new()),
        }
    }
}

impl AssetDownloader for KeyedDownloader {
    fn download<'a>(
        &'a self,
        url: &'a str,
        _cancellation: Option<&'a CancellationToken>,
        sink: &'a mut (dyn FnMut(&[u8]) -> Result<(), crate::runtime::SinkError> + Send),
    ) -> Pin<Box<dyn Future<Output = Result<String, AssetFetchError>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.lock().expect("calls").push(url.to_owned());
            let Some(body) = self.bodies.get(url) else {
                return Err(AssetFetchError::http(404));
            };
            for chunk in body.chunks(4) {
                sink(chunk).map_err(AssetFetchError::sink)?;
            }
            Ok(url.to_owned())
        })
    }
}

fn small_lock() -> RuntimeLock {
    lock(b"model", b"tokens", b"vad")
}

fn download_body(lock: &RuntimeLock) -> Vec<(String, Vec<u8>)> {
    let mut entries = vec![
        (
            "https://origin/model.int8.onnx".to_owned(),
            b"model".to_vec(),
        ),
        ("https://origin/tokens.txt".to_owned(), b"tokens".to_vec()),
        ("https://origin/silero_vad.onnx".to_owned(), b"vad".to_vec()),
    ];
    let _ = lock;
    entries.sort();
    entries
}

#[tokio::test]
async fn prepares_downloads_verifies_and_reuses_the_cache() {
    let temp = tempfile::tempdir().expect("temp");
    let config = SpeechConfig {
        data_root: temp.path().to_string_lossy().into_owned(),
        model_origins: vec!["https://origin".to_owned()],
        ..SpeechConfig::default()
    };
    let lock = small_lock();
    let bodies = download_body(&lock);
    let body_refs: Vec<(&str, &[u8])> = bodies
        .iter()
        .map(|(url, body)| (url.as_str(), body.as_slice()))
        .collect();
    let downloader = KeyedDownloader::new(&body_refs);
    let (prober, _calls, _) = fake(&[]);
    let mut states = Vec::new();
    let paths =
        prepare_runtime_with_lock(&config, &lock, &downloader, &prober, None, &mut |state| {
            states.push(state)
        })
        .await
        .expect("prepare");
    assert_eq!(std::fs::read(&paths.model).expect("model"), b"model");
    assert_eq!(std::fs::read(&paths.tokens).expect("tokens"), b"tokens");
    assert_eq!(std::fs::read(&paths.vad).expect("vad"), b"vad");
    assert_eq!(downloader.calls.lock().expect("calls").len(), 3);
    assert!(states.contains(&PreparationState {
        phase: PreparePhase::Checking,
        step: PrepareStep::Model,
        resource: None,
        completed_bytes: None,
        total_bytes: None,
    }));
    assert!(
        states
            .iter()
            .any(|state| state.phase == PreparePhase::Downloading
                && state.step == PrepareStep::Model
                && state.resource.as_deref() == Some("model.int8.onnx"))
    );
    assert!(
        states
            .iter()
            .any(|state| state.phase == PreparePhase::Checking && state.step == PrepareStep::Vad)
    );
    assert!(states.iter().any(|state| state.phase == PreparePhase::Checking
        && state.step == PrepareStep::Verify));

    let calls = downloader.calls.lock().expect("calls").len();
    prepare_runtime_with_lock(&config, &lock, &downloader, &prober, None, &mut |_| {})
        .await
        .expect("cached");
    assert_eq!(downloader.calls.lock().expect("calls").len(), calls);

    std::fs::write(&paths.model, b"bad").expect("corrupt");
    prepare_runtime_with_lock(&config, &lock, &downloader, &prober, None, &mut |_| {})
        .await
        .expect("repair");
    assert_eq!(std::fs::read(&paths.model).expect("model"), b"model");
    assert_eq!(downloader.calls.lock().expect("calls").len(), calls + 1);
}

#[tokio::test]
async fn reports_download_failures_and_cancellation() {
    let temp = tempfile::tempdir().expect("temp");
    let config = SpeechConfig {
        data_root: temp.path().to_string_lossy().into_owned(),
        model_origins: vec!["https://origin".to_owned()],
        ..SpeechConfig::default()
    };
    let lock = small_lock();
    let downloader = KeyedDownloader::new(&[]);
    let (prober, _calls, _) = fake(&[]);
    let error = prepare_runtime_with_lock(&config, &lock, &downloader, &prober, None, &mut |_| {})
        .await
        .expect_err("http");
    let PrepareError::Download(error) = error else {
        panic!("unexpected {error:?}");
    };
    assert!(error.to_string().contains("(HTTP 404)"));

    let token = CancellationToken::new();
    token.cancel();
    let error = prepare_runtime_with_lock(
        &config,
        &lock,
        &downloader,
        &prober,
        Some(&token),
        &mut |_| {},
    )
    .await
    .expect_err("cancelled");
    assert!(matches!(error, PrepareError::Cancelled));
}

use crate::selection::{
    AUTO, ProviderInfo, SelectionConfig, SelectionError, SelectionMode, SpeechSelection, resolve,
    saved_language, selection, validate_selection_config,
};

fn provider(id: &str, languages: &[&str], phase: &str) -> ProviderInfo {
    ProviderInfo {
        id: id.to_owned(),
        languages: languages
            .iter()
            .map(|language| (*language).to_owned())
            .collect(),
        phase: phase.to_owned(),
    }
}

fn sel_config(default_provider: &str, auto_order: &[&str], language: &str) -> SelectionConfig {
    SelectionConfig {
        default_provider: default_provider.to_owned(),
        auto_order: auto_order.iter().map(|id| (*id).to_owned()).collect(),
        language: language.to_owned(),
    }
}

#[test]
fn validates_reserved_and_empty_automatic_orders() {
    assert!(validate_selection_config(&sel_config("auto", &["a"], "auto")).is_ok());
    assert_eq!(
        validate_selection_config(&sel_config("auto", &[], "auto")),
        Err(SelectionError(
            "Automatic speech provider selection requires a non-empty autoOrder".to_owned()
        ))
    );
    assert!(validate_selection_config(&sel_config("a", &["auto"], "auto")).is_err());
    assert!(validate_selection_config(&sel_config("a", &[""], "auto")).is_err());
}

#[test]
fn explicit_selection_keeps_an_unregistered_id_and_falls_back_language() {
    let providers = [provider("a", &["zh"], "ready")];
    assert_eq!(
        selection(&providers, &sel_config("gone", &["a"], "en")).expect("selection"),
        SpeechSelection {
            mode: SelectionMode::Explicit,
            provider_id: "gone".to_owned(),
            language: AUTO.to_owned(),
        }
    );
    assert_eq!(
        selection(&providers, &sel_config("gone", &["a"], "zh")).expect("selection"),
        SpeechSelection {
            mode: SelectionMode::Explicit,
            provider_id: "gone".to_owned(),
            language: "zh".to_owned(),
        }
    );
}

#[test]
fn automatic_selection_prefers_recordable_then_non_refusing_then_first() {
    let providers = [
        provider("a", &["auto"], "unavailable"),
        provider("b", &["auto"], "loading"),
        provider("c", &["auto"], "standby"),
    ];
    let chosen =
        selection(&providers, &sel_config("auto", &["a", "b", "c"], "auto")).expect("auto");
    assert_eq!(chosen.provider_id, "c");
    assert_eq!(chosen.mode, SelectionMode::Auto);

    let providers = [
        provider("a", &["auto"], "failed"),
        provider("b", &["auto"], "loading"),
        provider("c", &["auto"], "unavailable"),
    ];
    assert_eq!(
        selection(&providers, &sel_config("auto", &["a", "b", "c"], "auto"))
            .expect("auto")
            .provider_id,
        "b"
    );
    let providers = [
        provider("a", &["auto"], "failed"),
        provider("c", &["auto"], "unavailable"),
    ];
    assert_eq!(
        selection(&providers, &sel_config("auto", &["a", "b", "c"], "auto"))
            .expect("auto")
            .provider_id,
        "a"
    );
    assert_eq!(
        selection(&[], &sel_config("auto", &["x", "y"], "auto"))
            .expect("auto")
            .provider_id,
        "x"
    );
    assert!(selection(&[], &sel_config("auto", &[], "auto")).is_err());
}

#[test]
fn saved_language_falls_back_when_no_provider_lists_it() {
    let providers = [provider("a", &["auto", "zh"], "ready")];
    assert_eq!(saved_language(&providers, "zh"), "zh");
    assert_eq!(saved_language(&providers, "en"), AUTO);
}

#[test]
fn resolve_pins_the_provider_and_known_language() {
    let providers = [
        provider("a", &["auto", "zh"], "ready"),
        provider("b", &["auto", "en"], "ready"),
    ];
    let config = sel_config("auto", &["a", "b"], "en");
    assert_eq!(
        resolve(&providers, &config, None, None).expect("resolve"),
        crate::selection::ResolvedSpec {
            provider_id: "a".to_owned(),
            language: "auto".to_owned(),
        }
    );
    assert_eq!(
        resolve(&providers, &config, Some("b"), Some("en")).expect("resolve"),
        crate::selection::ResolvedSpec {
            provider_id: "b".to_owned(),
            language: "en".to_owned(),
        }
    );
    assert_eq!(
        resolve(&providers, &config, Some("a"), Some("en")).expect("resolve"),
        crate::selection::ResolvedSpec {
            provider_id: "a".to_owned(),
            language: "auto".to_owned(),
        }
    );
    assert_eq!(
        resolve(&providers, &config, Some("gone"), None)
            .expect_err("missing")
            .to_string(),
        "Speech provider is unavailable: gone"
    );
    assert_eq!(
        resolve(&providers, &config, Some("a"), Some("fr"))
            .expect_err("language")
            .to_string(),
        "No registered speech provider supports language: fr"
    );
    assert!(resolve(&[], &sel_config("auto", &[], "auto"), None, None).is_err());
}

use crate::protocol::{
    ProtocolError, Transcript, TranscriptError, parse_ready_line, parse_transcript_body,
};

#[test]
fn parses_a_valid_readiness_port_and_rejects_bad_frames() {
    assert_eq!(
        parse_ready_line(r#"{"port":12345}"#, 100).expect("port"),
        12345
    );
    assert_eq!(
        parse_ready_line("{\"port\":12345}\r", 100).expect("crlf"),
        12345
    );
    for (frame, max) in [
        ("no JSON", 100),
        (r#"{"port":0}"#, 100),
        (r#"{"port":65536}"#, 100),
        (r#"{"port":99,"extra":1}"#, 100),
        (r#"{"port":99.5}"#, 100),
        (r#"{"port":"99"}"#, 100),
        ("x", 0),
    ] {
        assert!(
            matches!(parse_ready_line(frame, max), Err(ProtocolError(_))),
            "{frame}"
        );
    }
}

#[test]
fn parses_a_complete_transcript_and_refuses_invalid_bodies() {
    let body = r#"{"text":"测试","audioSeconds":1,"inferenceSeconds":0.1}"#.as_bytes();
    assert_eq!(
        parse_transcript_body(body, 100, 200).expect("transcript"),
        Transcript {
            text: "测试".to_owned(),
            audio_seconds: 1.0,
            inference_seconds: 0.1,
        }
    );
    assert!(matches!(
        parse_transcript_body(&[], 100, 200),
        Err(TranscriptError::Worker(message)) if message.contains("no response")
    ));
    assert!(matches!(
        parse_transcript_body(body, 1, 200),
        Err(TranscriptError::Worker(message)) if message.contains("byte limit")
    ));
    assert!(matches!(
        parse_transcript_body(b"broken", 100, 200),
        Err(TranscriptError::Worker(_))
    ));
    assert!(matches!(
        parse_transcript_body(
            br#"{"text":"x","audioSeconds":1,"inferenceSeconds":-1}"#,
            100,
            200
        ),
        Err(TranscriptError::Worker(_))
    ));
}

#[test]
fn classifies_marked_input_failures_only_on_input_statuses() {
    for status in [400, 413] {
        let body = br#"{"error":"rejected","code":"invalid-input"}"#;
        assert_eq!(
            parse_transcript_body(body, 100, status),
            Err(TranscriptError::Input("rejected".to_owned()))
        );
    }
    let body = br#"{"error":"rejected","code":"invalid-input"}"#;
    assert_eq!(
        parse_transcript_body(body, 100, 500),
        Err(TranscriptError::Worker("rejected".to_owned()))
    );
    let body = br#"{"error":"busy"}"#;
    assert_eq!(
        parse_transcript_body(body, 100, 400),
        Err(TranscriptError::Worker("busy".to_owned()))
    );
}

use crate::pcm::{frame_offsets, join_transcripts, restore_onset, wav_samples};

fn wav_with_samples(samples: &[i16]) -> Vec<u8> {
    let mut bytes = wave();
    bytes.truncate(44);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    let length = bytes.len() as u32;
    bytes[4..8].copy_from_slice(&(length - 8).to_le_bytes());
    bytes[40..44].copy_from_slice(&(length - 44).to_le_bytes());
    bytes
}

#[test]
fn decodes_pcm16_samples_into_normalized_floats() {
    let audio = wav_with_samples(&[0, 16_384, -16_384, i16::MAX, i16::MIN]);
    assert_eq!(
        wav_samples(&audio).expect("samples"),
        vec![0.0, 0.5, -0.5, 32_767.0 / 32_768.0, -1.0]
    );
    assert_eq!(
        wav_samples(&[0, 1]),
        Err(crate::wave::WaveError::NotCanonical)
    );
    assert!(wav_samples(&wav_with_samples(&[1])).is_ok());
    let mut odd = wav_with_samples(&[1]);
    odd.push(0);
    assert_eq!(wav_samples(&odd), Err(crate::wave::WaveError::NotCanonical));
}

#[test]
fn iterates_vad_frames_including_a_short_tail() {
    assert_eq!(frame_offsets(0, 512), vec![]);
    assert_eq!(frame_offsets(1024, 512), vec![(0, 512), (512, 1024)]);
    assert_eq!(frame_offsets(1000, 512), vec![(0, 512), (512, 1000)]);
    assert!(frame_offsets(10, 0).is_empty());
}

#[test]
fn restores_the_first_segment_onset_and_joins_transcripts() {
    let samples: Vec<f32> = (0..100).map(|index| index as f32).collect();
    let speech = vec![50.0, 51.0];
    assert_eq!(restore_onset(&samples, 0, &speech, 10), speech);
    assert_eq!(
        restore_onset(&samples, 20, &speech, 5),
        vec![15.0, 16.0, 17.0, 18.0, 19.0, 50.0, 51.0]
    );
    assert_eq!(
        restore_onset(&samples, 2, &speech, 10),
        vec![0.0, 1.0, 50.0, 51.0]
    );
    assert_eq!(
        join_transcripts([" 第一段 ", "", "第二段", "   "]),
        "第一段 第二段"
    );
    assert_eq!(join_transcripts(Vec::<String>::new()), "");
}

async fn recognition_server(
    transcribe: impl Fn(&[u8], &str) -> Result<Transcript, TranscribeError> + Send + Sync + 'static,
    max_audio_bytes: u64,
) -> (RecognitionServer, String) {
    let server = start_recognition_server("secret", max_audio_bytes, Arc::new(transcribe))
        .await
        .expect("server");
    let url = format!("http://127.0.0.1:{}/transcribe", server.port());
    (server, url)
}

fn transcript() -> Transcript {
    Transcript {
        text: "hello".to_owned(),
        audio_seconds: 1.5,
        inference_seconds: 0.25,
    }
}

#[tokio::test]
async fn returns_one_authenticated_transcription() {
    let spoken = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&spoken);
    let (server, url) = recognition_server(
        move |_audio, language| {
            captured.lock().expect("capture").push(language.to_owned());
            Ok(transcript())
        },
        1_000,
    )
    .await;
    let response = reqwest::Client::new()
        .post(format!("{url}?language=zh"))
        .header("authorization", "Bearer secret")
        .body(vec![0_u8; 46])
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(
        body,
        json!({"text": "hello", "audioSeconds": 1.5, "inferenceSeconds": 0.25})
    );
    assert_eq!(*spoken.lock().expect("capture"), vec!["zh".to_owned()]);
    server.shutdown();
}

#[tokio::test]
async fn refuses_a_missing_token_before_reading_the_body() {
    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&called);
    let (server, url) = recognition_server(
        move |_audio, _language| {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(transcript())
        },
        1_000,
    )
    .await;
    let response = reqwest::Client::new()
        .post(&url)
        .header("authorization", "Bearer wrong")
        .body(vec![0_u8; 46])
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(body, json!({"error": "Unauthorized"}));
    assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
    server.shutdown();
}

#[tokio::test]
async fn refuses_an_unknown_route_and_method() {
    let (server, url) = recognition_server(|_audio, _language| Ok(transcript()), 1_000).await;
    let client = reqwest::Client::new();
    let other = client
        .post(url.replace("/transcribe", "/other"))
        .header("authorization", "Bearer secret")
        .body(vec![0_u8; 46])
        .send()
        .await
        .expect("request");
    assert_eq!(other.status(), reqwest::StatusCode::NOT_FOUND);
    let get = client
        .get(&url)
        .header("authorization", "Bearer secret")
        .send()
        .await
        .expect("request");
    assert_eq!(get.status(), reqwest::StatusCode::NOT_FOUND);
    server.shutdown();
}

#[tokio::test]
async fn bounds_the_declared_recording_size() {
    let (server, url) = recognition_server(|_audio, _language| Ok(transcript()), 100).await;
    let client = reqwest::Client::new();
    let small = client
        .post(&url)
        .header("authorization", "Bearer secret")
        .body(vec![0_u8; 2])
        .send()
        .await
        .expect("request");
    assert_eq!(small.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    let large = client
        .post(&url)
        .header("authorization", "Bearer secret")
        .body(vec![0_u8; 200])
        .send()
        .await
        .expect("request");
    assert_eq!(large.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    let body: serde_json::Value = large.json().await.expect("json");
    assert_eq!(
        body,
        json!({"error": "Invalid speech audio size", "code": "invalid-input"})
    );
    server.shutdown();
}

#[tokio::test]
async fn reports_an_input_refusal_and_a_worker_failure() {
    let (input, input_url) = recognition_server(
        |_audio, _language| {
            Err(TranscribeError::Input(SpeechInputError(
                "Invalid speech WAV".to_owned(),
            )))
        },
        1_000,
    )
    .await;
    let response = reqwest::Client::new()
        .post(&input_url)
        .header("authorization", "Bearer secret")
        .body(vec![0_u8; 46])
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(
        body,
        json!({"error": "Invalid speech WAV", "code": "invalid-input"})
    );
    input.shutdown();

    let (failed, failed_url) = recognition_server(
        |_audio, _language| Err(TranscribeError::Failed("model broke".to_owned())),
        1_000,
    )
    .await;
    let response = reqwest::Client::new()
        .post(&failed_url)
        .header("authorization", "Bearer secret")
        .body(vec![0_u8; 46])
        .send()
        .await
        .expect("request");
    assert_eq!(
        response.status(),
        reqwest::StatusCode::INTERNAL_SERVER_ERROR
    );
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(body, json!({"error": "model broke"}));
    failed.shutdown();
}

async fn read_ready_from(
    bytes: &[u8],
    limit: usize,
    cancellation: &CancellationToken,
) -> Result<u16, ReadinessError> {
    let mut reader = tokio::io::BufReader::new(bytes);
    read_ready(&mut reader, limit, cancellation).await
}

#[tokio::test]
async fn reads_one_bounded_readiness_frame() {
    assert_eq!(
        read_ready_from(
            b"{\"port\":54321}\nrest ignored",
            64,
            &CancellationToken::new()
        )
        .await
        .expect("ready"),
        54321
    );
    assert_eq!(
        read_ready_from(b"{\"port\":1}\n", 11, &CancellationToken::new())
            .await
            .expect("exact bound"),
        1
    );
}

#[tokio::test]
async fn refuses_oversized_malformed_and_unfinished_readiness() {
    assert_eq!(
        read_ready_from(b"{\"port\":1234}\n", 5, &CancellationToken::new()).await,
        Err(ReadinessError::Exceeded)
    );
    assert!(matches!(
        read_ready_from(b"not json\n", 64, &CancellationToken::new()).await,
        Err(ReadinessError::Invalid(_))
    ));
    assert!(matches!(
        read_ready_from(b"{\"port\":1,\"extra\":2}\n", 64, &CancellationToken::new()).await,
        Err(ReadinessError::Invalid(_))
    ));
    assert_eq!(
        read_ready_from(b"{\"port\":1}", 64, &CancellationToken::new()).await,
        Err(ReadinessError::Exited)
    );
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert_eq!(
        read_ready_from(b"{\"port\":1}\n", 64, &cancellation).await,
        Err(ReadinessError::Cancelled)
    );
}

#[derive(Clone)]
struct TranscriptReply {
    status: u16,
    body: Vec<u8>,
}

async fn transcript_server() -> (String, tokio::task::JoinHandle<()>) {
    async fn handle(
        axum::extract::State(replies): axum::extract::State<
            Arc<std::collections::HashMap<String, TranscriptReply>>,
        >,
        request: axum::http::Request<axum::body::Body>,
    ) -> axum::response::Response {
        let path = request.uri().path().to_owned();
        let reply = replies.get(&path).expect("route");
        axum::response::Response::builder()
            .status(axum::http::StatusCode::from_u16(reply.status).expect("status"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(reply.body.clone()))
            .expect("response")
    }
    let replies: std::collections::HashMap<String, TranscriptReply> = [
        (
            "/ok".to_owned(),
            TranscriptReply {
                status: 200,
                body: br#"{"text":"hello","audioSeconds":1.5,"inferenceSeconds":0.25}"#.to_vec(),
            },
        ),
        (
            "/bad".to_owned(),
            TranscriptReply {
                status: 400,
                body: br#"{"error":"Invalid speech WAV","code":"invalid-input"}"#.to_vec(),
            },
        ),
        (
            "/huge".to_owned(),
            TranscriptReply {
                status: 200,
                body: vec![b'x'; 2_000],
            },
        ),
        (
            "/text".to_owned(),
            TranscriptReply {
                status: 200,
                body: b"not json".to_vec(),
            },
        ),
        (
            "/empty".to_owned(),
            TranscriptReply {
                status: 200,
                body: Vec::new(),
            },
        ),
    ]
    .into_iter()
    .collect();
    let app = axum::Router::new()
        .fallback(handle)
        .with_state(Arc::new(replies));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("listener");
    let addr = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), task)
}

#[tokio::test]
async fn reads_a_bounded_transcript_response() {
    let (base, task) = transcript_server().await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{base}/ok"))
        .send()
        .await
        .expect("response");
    let transcript = read_transcript(response, 1_024).await.expect("transcript");
    assert_eq!(
        transcript,
        Transcript {
            text: "hello".to_owned(),
            audio_seconds: 1.5,
            inference_seconds: 0.25,
        }
    );
    task.abort();
}

#[tokio::test]
async fn classifies_transcript_refusals_and_bounds_the_body() {
    let (base, task) = transcript_server().await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{base}/bad"))
        .send()
        .await
        .expect("response");
    assert_eq!(
        read_transcript(response, 1_024).await,
        Err(TranscriptError::Input("Invalid speech WAV".to_owned()))
    );
    let response = client
        .get(format!("{base}/huge"))
        .send()
        .await
        .expect("response");
    assert_eq!(
        read_transcript(response, 100).await,
        Err(TranscriptError::Worker(
            "Speech transcript exceeds the byte limit".to_owned()
        ))
    );
    let response = client
        .get(format!("{base}/text"))
        .send()
        .await
        .expect("response");
    assert!(matches!(
        read_transcript(response, 1_024).await,
        Err(TranscriptError::Worker(_))
    ));
    let response = client
        .get(format!("{base}/empty"))
        .send()
        .await
        .expect("response");
    assert_eq!(
        read_transcript(response, 1_024).await,
        Err(TranscriptError::Worker(
            "Speech worker returned no response".to_owned()
        ))
    );
    task.abort();
}

fn noop_cleanup() -> IdleCleanup {
    Arc::new(|| Box::pin(async {}))
}

fn counting_cleanup(counter: Arc<std::sync::atomic::AtomicUsize>) -> IdleCleanup {
    Arc::new(move || {
        let counter = Arc::clone(&counter);
        Box::pin(async move {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    })
}

fn quick_queue() -> SerialQueue {
    SerialQueue::new(
        QueueConfig {
            max_pending: 4,
            idle_timeout: Some(Duration::from_secs(60)),
        },
        noop_cleanup(),
    )
}

async fn record_job(
    id: u32,
    order: Arc<std::sync::Mutex<Vec<u32>>>,
    _cancellation: CancellationToken,
) -> Result<u32, QueueError> {
    order.lock().expect("order").push(id);
    tokio::task::yield_now().await;
    Ok(id)
}

#[tokio::test]
async fn runs_admitted_jobs_in_order() {
    let queue = quick_queue();
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let token = CancellationToken::new();
    let first = record_job(1, Arc::clone(&order), CancellationToken::new());
    let second = record_job(2, Arc::clone(&order), CancellationToken::new());
    let third = record_job(3, Arc::clone(&order), CancellationToken::new());
    let (a, b, c) = tokio::join!(
        queue.enqueue(&token, move |_| first),
        queue.enqueue(&token, move |_| second),
        queue.enqueue(&token, move |_| third),
    );
    assert_eq!((a, b, c), (Ok(1), Ok(2), Ok(3)));
    assert_eq!(*order.lock().expect("order"), vec![1, 2, 3]);
}

#[tokio::test]
async fn refuses_a_job_when_the_pending_bound_is_reached() {
    let queue = SerialQueue::new(
        QueueConfig {
            max_pending: 1,
            idle_timeout: None,
        },
        noop_cleanup(),
    );
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let running = {
        let queue = queue.clone();
        tokio::spawn(async move {
            queue
                .enqueue(&CancellationToken::new(), move |_| async move {
                    let _ = started_tx.send(());
                    let _ = release_rx.await;
                    Ok(())
                })
                .await
        })
    };
    started_rx.await.expect("started");
    assert_eq!(
        queue
            .enqueue(&CancellationToken::new(), |_| async { Ok(()) })
            .await,
        Err(QueueError::Full)
    );
    release_tx.send(()).expect("release");
    running.await.expect("join").expect("job");
}

#[tokio::test]
async fn a_cancelled_waiter_never_runs() {
    let queue = SerialQueue::new(
        QueueConfig {
            max_pending: 2,
            idle_timeout: None,
        },
        noop_cleanup(),
    );
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let running = {
        let queue = queue.clone();
        tokio::spawn(async move {
            queue
                .enqueue(&CancellationToken::new(), move |_| async move {
                    let _ = started_tx.send(());
                    let _ = release_rx.await;
                    Ok(())
                })
                .await
        })
    };
    started_rx.await.expect("started");
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&ran);
    let cancellation = CancellationToken::new();
    let waiter = {
        let queue = queue.clone();
        let cancellation = cancellation.clone();
        tokio::spawn(async move {
            queue
                .enqueue(&cancellation, move |_| async move {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
                .await
        })
    };
    cancellation.cancel();
    assert_eq!(waiter.await.expect("join"), Err(QueueError::Cancelled));
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    release_tx.send(()).expect("release");
    running.await.expect("join").expect("job");
}

#[tokio::test]
async fn cleans_up_once_after_the_last_job_idles() {
    let cleaned = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let queue = SerialQueue::new(
        QueueConfig {
            max_pending: 4,
            idle_timeout: Some(Duration::from_millis(30)),
        },
        counting_cleanup(Arc::clone(&cleaned)),
    );
    queue
        .enqueue(&CancellationToken::new(), |_| async {
            Ok::<_, QueueError>(())
        })
        .await
        .expect("first");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(cleaned.load(std::sync::atomic::Ordering::SeqCst), 1);
    queue
        .enqueue(&CancellationToken::new(), |_| async {
            Ok::<_, QueueError>(())
        })
        .await
        .expect("second");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(cleaned.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn dispose_waits_for_admitted_jobs_and_closes_admission() {
    let cleaned = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let queue = SerialQueue::new(
        QueueConfig {
            max_pending: 2,
            idle_timeout: Some(Duration::from_secs(60)),
        },
        counting_cleanup(Arc::clone(&cleaned)),
    );
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let running = {
        let queue = queue.clone();
        tokio::spawn(async move {
            queue
                .enqueue(&CancellationToken::new(), move |_| async move {
                    let _ = started_tx.send(());
                    let _ = release_rx.await;
                    Ok(())
                })
                .await
        })
    };
    started_rx.await.expect("started");
    let mut disposing = {
        let queue = queue.clone();
        tokio::spawn(async move { queue.dispose().await })
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(40), &mut disposing)
            .await
            .is_err()
    );
    release_tx.send(()).expect("release");
    running.await.expect("join").expect("job");
    tokio::time::timeout(Duration::from_secs(1), disposing)
        .await
        .expect("disposed")
        .expect("join");
    assert_eq!(cleaned.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        queue
            .enqueue(&CancellationToken::new(), |_| async { Ok(()) })
            .await,
        Err(QueueError::Cancelled)
    );
}
