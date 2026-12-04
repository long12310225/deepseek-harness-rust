//! Speech-to-text primitives: download failure classification and safe
//! diagnostics for the managed local SenseVoice recognizer.
//!
//! Ports `packages/experimental/speech-to-text-sensevoice/src/{config,download-error}.ts`.
//! Runtime, model download, VAD, inference, and worker management are later
//! units.

#![forbid(unsafe_code)]

mod client;
mod config;
mod download_error;
mod input;
mod model_sources;
mod pcm;
mod protocol;
mod queue;
mod runtime;
mod selection;
mod server;
mod transport;
mod wave;
mod worker;

pub use client::{
    DEFAULT_INFERENCE_TIMEOUT, DEFAULT_MAX_RESPONSE_BYTES, InferenceError, InferenceSettings,
    transcribe_http,
};
pub use config::{MAX_TIMER_DELAY_MS, Precision, SpeechConfig, SpeechConfigError};
pub use download_error::{
    DownloadErrorInfo, DownloadFailure, DownloadFailureReason, SpeechDownloadError,
    classify_download_failure, download_error_message,
};
pub use input::{LANGS, SpeechInputError, validate_input};
pub use model_sources::{ModelProber, ModelSourceError, order_model_sources};
pub use pcm::{SAMPLE_RATE, WINDOW, frame_offsets, join_transcripts, restore_onset, wav_samples};
pub use protocol::{
    ProtocolError, Transcript, TranscriptError, parse_ready_line, parse_transcript_body,
};
pub use queue::{IdleCleanup, QueueConfig, QueueError, SerialQueue};
pub use runtime::{
    Asset, AssetDownloader, AssetFetchError, DownloadError, PreparationState, PrepareError,
    PreparePhase, PrepareStep, RuntimeError, RuntimeLock, RuntimePaths, SinkError, asset_lock,
    download_asset, inspect_runtime, inspect_runtime_with_lock, matches_asset, prepare_runtime,
    prepare_runtime_with_lock, resolve_runtime, verify_runtime,
};
pub use selection::{
    AUTO, ProviderInfo, ResolvedSpec, SelectionConfig, SelectionError, SelectionMode,
    SpeechSelection, resolve, saved_language, selection, validate_selection_config,
};
pub use server::{
    MIN_AUDIO_BYTES, RecognitionServer, TranscribeError, Transcriber, start_recognition_server,
};
pub use transport::{ReadinessError, read_ready, read_transcript};
pub use wave::{WaveError, validate_wave};
pub use worker::{WorkerCommand, WorkerProcess, WorkerStartError, start_worker};

#[cfg(test)]
mod tests;
