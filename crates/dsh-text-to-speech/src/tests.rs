use super::*;
use futures::StreamExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct FakeProvider {
    info: SynthesisProviderInfo,
    chunks: Vec<Vec<u8>>,
    error: Option<SpeechSynthesisError>,
    started: AtomicUsize,
    cancelled: AtomicBool,
}

impl FakeProvider {
    fn new(id: &str, voices: &[&str], chunks: &[&[u8]]) -> Arc<Self> {
        Arc::new(Self {
            info: SynthesisProviderInfo {
                id: id.to_owned(),
                name: id.to_owned(),
                location: ProviderLocation::HostLocal,
                audio: SynthesisAudioFormat {
                    sample_rate: 16_000,
                },
                max_characters: 10,
                voices: voices.iter().map(|voice| (*voice).to_owned()).collect(),
            },
            chunks: chunks.iter().map(|chunk| chunk.to_vec()).collect(),
            error: None,
            started: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
        })
    }

    fn failing(mut self: Arc<Self>, error: SpeechSynthesisError) -> Arc<Self> {
        Arc::get_mut(&mut self).expect("sole owner").error = Some(error);
        self
    }
}

#[async_trait]
impl SynthesisProvider for FakeProvider {
    fn info(&self) -> &SynthesisProviderInfo {
        &self.info
    }

    async fn synthesize(
        &self,
        _input: SynthesisInput,
        cancellation: CancellationToken,
        sink: SynthesisSink,
    ) -> Result<(), SpeechSynthesisError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        for chunk in &self.chunks {
            if cancellation.is_cancelled() {
                self.cancelled.store(true, Ordering::SeqCst);
                return Ok(());
            }
            if sink.send(Ok(chunk.clone())).await.is_err() {
                return Ok(());
            }
        }
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

fn registry() -> Arc<TextToSpeech> {
    TextToSpeech::new(TextToSpeechConfig {
        default_provider: "fake".to_owned(),
        voice: None,
    })
}

#[tokio::test]
async fn registers_once_and_snapshots_the_saved_or_default_voice() {
    let registry = registry();
    let provider = FakeProvider::new("fake", &["a", "b"], &[]);
    let handle = registry.register(provider).expect("register");
    assert!(
        registry
            .register(FakeProvider::new("fake", &["a"], &[]))
            .is_err()
    );
    assert!(
        registry
            .register(FakeProvider::new("empty", &[], &[]))
            .is_err()
    );
    let snapshot = registry.snapshot();
    assert_eq!(snapshot.selected, "fake");
    assert_eq!(snapshot.providers.len(), 1);
    assert_eq!(snapshot.providers[0].voice, "a");
    registry
        .configure(&SynthesisSelectionPatch {
            voice: "b".to_owned(),
        })
        .expect("configure");
    assert_eq!(registry.snapshot().providers[0].voice, "b");
    assert!(
        registry
            .configure(&SynthesisSelectionPatch {
                voice: "missing".to_owned(),
            })
            .is_err()
    );
    handle.dispose().await;
    assert!(registry.snapshot().providers.is_empty());
}

#[test]
fn resolves_the_saved_and_named_voice_and_counts_utf16_units() {
    let registry = registry();
    let _handle = registry
        .register(FakeProvider::new("fake", &["a", "b"], &[]))
        .expect("register");
    registry
        .configure(&SynthesisSelectionPatch {
            voice: "b".to_owned(),
        })
        .expect("configure");
    let saved = registry
        .resolve(SynthesisRequest {
            text: "hello".to_owned(),
            voice: None,
        })
        .expect("resolve");
    assert_eq!(saved.voice, "b");
    let named = registry
        .resolve(SynthesisRequest {
            text: "hello".to_owned(),
            voice: Some("a".to_owned()),
        })
        .expect("resolve");
    assert_eq!(named.voice, "a");
    let error = registry
        .resolve(SynthesisRequest {
            text: "😀😀😀😀😀😀".to_owned(),
            voice: None,
        })
        .expect_err("too long");
    assert!(matches!(error, SynthesisError::Message(message) if message.contains("got 12")));
    assert!(
        registry
            .resolve(SynthesisRequest {
                text: "hello".to_owned(),
                voice: Some("missing".to_owned()),
            })
            .is_err()
    );
}

#[test]
fn refuses_a_missing_provider() {
    let registry = TextToSpeech::new(TextToSpeechConfig {
        default_provider: "absent".to_owned(),
        voice: None,
    });
    let error = registry
        .resolve(SynthesisRequest {
            text: "hello".to_owned(),
            voice: None,
        })
        .expect_err("missing");
    assert!(matches!(
        error,
        SynthesisError::Synthesis(SpeechSynthesisError {
            code: SynthesisFailureCode::ServiceUnavailable,
            ..
        })
    ));
}

#[tokio::test]
async fn streams_chunks_and_a_terminal_failure() {
    let registry = registry();
    let _handle = registry
        .register(FakeProvider::new("fake", &["a"], &[b"one", b"two"]))
        .expect("register");
    let spec = registry
        .resolve(SynthesisRequest {
            text: "hello".to_owned(),
            voice: None,
        })
        .expect("resolve");
    let mut stream = registry
        .synthesize(&spec, CancellationToken::new())
        .expect("synthesize");
    assert_eq!(stream.next().await.expect("chunk").expect("ok"), b"one");
    assert_eq!(stream.next().await.expect("chunk").expect("ok"), b"two");
    assert!(stream.next().await.is_none());

    let failing = FakeProvider::new("failing", &["a"], &[b"partial"]).failing(
        SpeechSynthesisError::new(SynthesisFailureCode::RateLimited, "slow down"),
    );
    let config = TextToSpeech::new(TextToSpeechConfig {
        default_provider: "failing".to_owned(),
        voice: None,
    });
    let _handle = config.register(failing).expect("register");
    let spec = config
        .resolve(SynthesisRequest {
            text: "hello".to_owned(),
            voice: None,
        })
        .expect("resolve");
    let mut stream = config
        .synthesize(&spec, CancellationToken::new())
        .expect("synthesize");
    assert_eq!(stream.next().await.expect("chunk").expect("ok"), b"partial");
    let error = stream.next().await.expect("error").expect_err("failure");
    assert_eq!(error.code, SynthesisFailureCode::RateLimited);
}

#[tokio::test]
async fn a_withdrawn_registration_rejects_later_syntheses() {
    let registry = registry();
    let provider = FakeProvider::new("fake", &["a"], &[b"one"]);
    let handle = registry.register(provider).expect("register");
    let spec = registry
        .resolve(SynthesisRequest {
            text: "hello".to_owned(),
            voice: None,
        })
        .expect("resolve");
    handle.dispose().await;
    assert!(registry.snapshot().providers.is_empty());
    let error = match registry.synthesize(&spec, CancellationToken::new()) {
        Ok(_) => panic!("withdrawn provider must refuse"),
        Err(error) => error,
    };
    assert!(
        matches!(error, SynthesisError::Message(message) if message.contains("no longer registered"))
    );
}

#[tokio::test]
async fn follow_yields_the_initial_snapshot_and_changes_only() {
    let registry = registry();
    let _handle = registry
        .register(FakeProvider::new("fake", &["a", "b"], &[]))
        .expect("register");
    let mut stream = registry.follow(CancellationToken::new());
    let first = stream.next().await.expect("initial");
    assert_eq!(first.providers[0].voice, "a");
    registry
        .configure(&SynthesisSelectionPatch {
            voice: "b".to_owned(),
        })
        .expect("configure");
    let changed = tokio::time::timeout(std::time::Duration::from_secs(1), stream.next())
        .await
        .expect("change")
        .expect("snapshot");
    assert_eq!(changed.providers[0].voice, "b");
}

#[tokio::test]
async fn dispose_cancels_provider_calls() {
    let registry = registry();
    let provider = FakeProvider::new("fake", &["a"], &[b"one"]);
    let started = Arc::clone(&provider);
    let _handle = registry.register(provider).expect("register");
    let spec = registry
        .resolve(SynthesisRequest {
            text: "hello".to_owned(),
            voice: None,
        })
        .expect("resolve");
    let _stream = registry
        .synthesize(&spec, CancellationToken::new())
        .expect("synthesize");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(started.started.load(Ordering::SeqCst), 1);
    registry.dispose().await;
    assert!(registry.is_disposed());
    assert!(registry.snapshot().providers.is_empty());
}
