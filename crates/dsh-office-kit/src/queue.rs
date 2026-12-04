//! Bounded source admission, shared content conversion, and caller-owned
//! output delivery.
//!
//! Ports `packages/document/office-kit/src/queue.ts`.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::error::OfficeKitError;
use crate::types::{
    OfficeConverter, OfficeKitGeneration, OfficeKitKey, OfficeKitPriority, OfficeOperationOutput,
    QueueConfig, QueueRequest, QueueResult,
};

/// One converter generation owns every queued source, conversion, reader, and
/// retained result.
#[derive(Clone)]
pub struct ConversionQueue {
    inner: Arc<Inner>,
}

struct Inner {
    config: QueueConfig,
    generation: OfficeKitGeneration,
    converter: Arc<dyn OfficeConverter>,
    state: Mutex<QueueState>,
    tasks: Mutex<JoinSet<()>>,
}

struct QueueState {
    ready: IndexMap<OfficeKitKey, Stored>,
    aliases: IndexMap<String, OfficeKitKey>,
    sources: HashMap<String, u64>,
    digests: HashMap<OfficeKitKey, u64>,
    queue: Vec<u64>,
    jobs: HashMap<u64, Job>,
    cached_bytes: u64,
    source_bytes: u64,
    running: usize,
    background: usize,
    readers: usize,
    disposed: bool,
    next_job: u64,
    next_reader: u64,
}

struct Job {
    request: Arc<QueueRequest>,
    #[allow(dead_code)]
    operation: String,
    cancellation: CancellationToken,
    readers: HashMap<u64, Reader>,
    sources: BTreeSet<String>,
    priority: OfficeKitPriority,
    state: JobState,
    reservation: u64,
}

struct Reader {
    source: String,
    priority: OfficeKitPriority,
    sender: oneshot::Sender<Result<Stored, OfficeKitError>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobState {
    Queued,
    Running,
}

#[derive(Clone)]
struct Stored {
    output: OfficeOperationOutput,
    cache_key: OfficeKitKey,
    generation: OfficeKitGeneration,
}

enum RunOutcome {
    Success(Stored),
    Failed(OfficeKitError),
    Merged,
    Gone,
}

impl ConversionQueue {
    /// Build a queue for one provider generation.
    #[must_use]
    pub fn new(
        config: QueueConfig,
        generation: OfficeKitGeneration,
        converter: Arc<dyn OfficeConverter>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                generation,
                converter,
                state: Mutex::new(QueueState {
                    ready: IndexMap::new(),
                    aliases: IndexMap::new(),
                    sources: HashMap::new(),
                    digests: HashMap::new(),
                    queue: Vec::new(),
                    jobs: HashMap::new(),
                    cached_bytes: 0,
                    source_bytes: 0,
                    running: 0,
                    background: 0,
                    readers: 0,
                    disposed: false,
                    next_job: 0,
                    next_reader: 0,
                }),
                tasks: Mutex::new(JoinSet::new()),
            }),
        }
    }

    /// Admit metadata before loading bytes and share conversion across
    /// authorized readers.
    ///
    /// # Errors
    ///
    /// `input-too-large`, `busy`, `unavailable`, `source-changed`, the
    /// converter's failure, or `cancelled` when this reader withdraws.
    pub async fn read(
        &self,
        request: QueueRequest,
        signal: Option<CancellationToken>,
    ) -> Result<QueueResult, OfficeKitError> {
        if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(OfficeKitError::cancelled());
        }
        let request = Arc::new(request);
        if let Some(bytes) = request.source.bytes()
            && bytes > self.inner.config.max_input_bytes
        {
            return Err(OfficeKitError::new(
                "input-too-large",
                "The Office source exceeds maxInputBytes.",
            ));
        }
        let operation = request.operation.identity();
        let source = source_identity(&request, &operation);
        let (job_id, reader_id, receiver) = self.admit(&request, &source, &operation).await?;
        self.inner.drain().await;
        let received = match signal {
            None => receiver.await,
            Some(token) => tokio::select! {
                biased;
                () = token.cancelled() => {
                    self.cancel_reader(job_id, reader_id, &source).await;
                    return Err(OfficeKitError::cancelled());
                }
                result = receiver => result,
            },
        };
        match received {
            Ok(Ok(stored)) => Ok(result(stored)),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(unavailable()),
        }
    }

    /// Cancel all readers and wait until actual reads and conversions finish.
    pub async fn dispose(&self) {
        {
            let mut state = self.inner.state.lock().await;
            state.disposed = true;
            let ids: Vec<u64> = state.jobs.keys().copied().collect();
            for id in ids {
                fail_locked(&mut state, id, unavailable());
            }
            state.ready.clear();
            state.aliases.clear();
            state.cached_bytes = 0;
        }
        let mut tasks = {
            let mut set = self.inner.tasks.lock().await;
            std::mem::take(&mut *set)
        };
        while tasks.join_next().await.is_some() {}
    }

    async fn admit(
        &self,
        request: &Arc<QueueRequest>,
        source: &str,
        operation: &str,
    ) -> Result<(u64, u64, oneshot::Receiver<Result<Stored, OfficeKitError>>), OfficeKitError> {
        let mut state = self.inner.state.lock().await;
        if state.disposed {
            return Err(unavailable());
        }
        if let Some(cached) = cache_hit(&mut state, source) {
            let (sender, receiver) = oneshot::channel();
            let _ = sender.send(Ok(cached));
            return Ok((u64::MAX, u64::MAX, receiver));
        }
        let background = request.priority == OfficeKitPriority::Background;
        let reader_limit = if background {
            self.inner.config.max_readers.saturating_sub(1)
        } else {
            self.inner.config.max_readers
        };
        if state.readers >= reader_limit {
            return Err(busy());
        }
        if background && self.inner.config.max_background_conversions == 0 {
            return Err(busy());
        }
        let job_id = if let Some(id) = state.sources.get(source).copied() {
            id
        } else {
            if state.queue.len() >= self.inner.config.max_queued_jobs {
                let obsolete = if background {
                    None
                } else {
                    state.queue.iter().copied().find(|id| {
                        state
                            .jobs
                            .get(id)
                            .is_some_and(|job| job.priority == OfficeKitPriority::Background)
                    })
                };
                let Some(obsolete) = obsolete else {
                    return Err(busy());
                };
                fail_locked(&mut state, obsolete, busy());
            }
            let id = state.next_job;
            state.next_job += 1;
            let mut sources = BTreeSet::new();
            sources.insert(source.to_owned());
            state.jobs.insert(
                id,
                Job {
                    request: Arc::clone(request),
                    operation: operation.to_owned(),
                    cancellation: CancellationToken::new(),
                    readers: HashMap::new(),
                    sources,
                    priority: request.priority,
                    state: JobState::Queued,
                    reservation: reservation(request, self.inner.config.max_input_bytes),
                },
            );
            state.sources.insert(source.to_owned(), id);
            state.queue.push(id);
            id
        };
        if !background && let Some(job) = state.jobs.get_mut(&job_id) {
            job.priority = OfficeKitPriority::Foreground;
        }
        let reader_id = state.next_reader;
        state.next_reader += 1;
        let (sender, receiver) = oneshot::channel();
        let Some(job) = state.jobs.get_mut(&job_id) else {
            return Err(unavailable());
        };
        job.readers.insert(
            reader_id,
            Reader {
                source: source.to_owned(),
                priority: request.priority,
                sender,
            },
        );
        state.readers += 1;
        Ok((job_id, reader_id, receiver))
    }

    async fn cancel_reader(&self, job_id: u64, reader_id: u64, source: &str) {
        {
            let mut state = self.inner.state.lock().await;
            let mut removed = false;
            let mut keep_source = false;
            let mut empty = false;
            if let Some(job) = state.jobs.get_mut(&job_id) {
                removed = job.readers.remove(&reader_id).is_some();
                if removed {
                    if job.state == JobState::Queued {
                        job.priority = if job
                            .readers
                            .values()
                            .any(|reader| reader.priority == OfficeKitPriority::Foreground)
                        {
                            OfficeKitPriority::Foreground
                        } else {
                            OfficeKitPriority::Background
                        };
                    }
                    keep_source = job.readers.values().any(|reader| reader.source == source);
                    if !keep_source {
                        job.sources.remove(source);
                    }
                    empty = job.readers.is_empty();
                }
            }
            if !removed {
                return;
            }
            state.readers = state.readers.saturating_sub(1);
            if !keep_source && state.sources.get(source) == Some(&job_id) {
                state.sources.remove(source);
            }
            if empty {
                let queued = state
                    .jobs
                    .get(&job_id)
                    .is_some_and(|job| job.state == JobState::Queued);
                if let Some(job) = state.jobs.get_mut(&job_id) {
                    job.cancellation.cancel();
                }
                if queued {
                    state.queue.retain(|id| *id != job_id);
                    if let Some(job) = state.jobs.remove(&job_id) {
                        debug_assert_eq!(job.state, JobState::Queued);
                    }
                }
            }
        }
        self.inner.drain().await;
    }
}

impl Inner {
    fn drain(self: &Arc<Self>) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.drain_inner())
    }

    async fn drain_inner(self: &Arc<Self>) {
        loop {
            {
                let mut tasks = self.tasks.lock().await;
                while tasks.try_join_next().is_some() {}
            }
            let mut state = self.state.lock().await;
            if state.disposed || state.running >= self.config.max_concurrent_conversions {
                break;
            }
            let foreground_waiting = state.queue.iter().any(|id| {
                state
                    .jobs
                    .get(id)
                    .is_some_and(|job| job.priority == OfficeKitPriority::Foreground)
            });
            let background_limit = self.config.max_background_conversions.min(
                self.config
                    .max_concurrent_conversions
                    .saturating_sub(1)
                    .max(1),
            );
            let mut chosen = None;
            for (index, id) in state.queue.iter().copied().enumerate() {
                let Some(job) = state.jobs.get(&id) else {
                    continue;
                };
                if foreground_waiting && job.priority != OfficeKitPriority::Foreground {
                    continue;
                }
                if job.priority == OfficeKitPriority::Background
                    && state.background >= background_limit
                {
                    continue;
                }
                if state.source_bytes.saturating_add(job.reservation) > self.config.max_source_bytes
                {
                    continue;
                }
                chosen = Some((
                    index,
                    id,
                    job.reservation,
                    job.priority == OfficeKitPriority::Background,
                ));
                break;
            }
            let Some((index, job_id, reserved, background)) = chosen else {
                break;
            };
            state.queue.remove(index);
            if let Some(job) = state.jobs.get_mut(&job_id) {
                job.state = JobState::Running;
            }
            state.running += 1;
            if background {
                state.background += 1;
            }
            state.source_bytes = state.source_bytes.saturating_add(reserved);
            drop(state);
            let inner = Arc::clone(self);
            let mut tasks = self.tasks.lock().await;
            tasks.spawn(async move {
                let outcome = inner.run_once(job_id, reserved).await;
                inner
                    .finish_task(job_id, reserved, background, outcome)
                    .await;
                inner.drain().await;
            });
        }
    }

    async fn run_once(&self, job_id: u64, reserved: u64) -> RunOutcome {
        let Some((request, signal)) = ({
            let state = self.state.lock().await;
            state
                .jobs
                .get(&job_id)
                .map(|job| (Arc::clone(&job.request), job.cancellation.clone()))
        }) else {
            return RunOutcome::Gone;
        };
        if signal.is_cancelled() {
            return RunOutcome::Failed(unavailable());
        }
        let input = match request.source.read(&signal, reserved).await {
            Ok(input) => input,
            Err(error) => return RunOutcome::Failed(error),
        };
        if signal.is_cancelled() {
            return RunOutcome::Failed(OfficeKitError::cancelled());
        }
        if input.version != request.source.version() {
            return RunOutcome::Failed(OfficeKitError::new(
                "source-changed",
                "The source changed while waiting for conversion.",
            ));
        }
        if input.bytes.len() as u64 > reserved {
            return RunOutcome::Failed(OfficeKitError::new(
                "input-too-large",
                "The source exceeds its reserved read capacity.",
            ));
        }
        let operation = request.operation.identity();
        let digest = digest_bytes(&request.extension, &operation, &input.bytes);
        let key = OfficeKitKey::new(format!("{}:{}", self.generation.as_str(), digest));
        {
            let mut state = self.state.lock().await;
            if let Some(cached) = state.ready.shift_remove(&key) {
                state.ready.insert(key.clone(), cached.clone());
                return RunOutcome::Success(cached);
            }
            if let Some(existing) = state.digests.get(&key).copied() {
                let live = state
                    .jobs
                    .get(&existing)
                    .is_some_and(|job| !job.cancellation.is_cancelled());
                if live {
                    merge_job(&mut state, job_id, existing);
                    return RunOutcome::Merged;
                }
            }
            state.digests.insert(key.clone(), job_id);
        }
        let converted = self
            .converter
            .convert(&input.bytes, &request, &signal)
            .await;
        {
            let mut state = self.state.lock().await;
            if state.digests.get(&key) == Some(&job_id) {
                state.digests.remove(&key);
            }
        }
        match converted {
            Ok(output) => {
                if signal.is_cancelled() {
                    return RunOutcome::Failed(OfficeKitError::cancelled());
                }
                let stored = Stored {
                    output,
                    cache_key: key,
                    generation: self.generation.clone(),
                };
                self.retain(&stored).await;
                RunOutcome::Success(stored)
            }
            Err(error) => RunOutcome::Failed(error),
        }
    }

    async fn finish_task(&self, job_id: u64, reserved: u64, background: bool, outcome: RunOutcome) {
        {
            let mut state = self.state.lock().await;
            state.running = state.running.saturating_sub(1);
            if background {
                state.background = state.background.saturating_sub(1);
            }
            state.source_bytes = state.source_bytes.saturating_sub(reserved);
            if let Some(mut job) = state.jobs.remove(&job_id) {
                if job.state == JobState::Queued {
                    state.queue.retain(|id| *id != job_id);
                }
                for source in &job.sources {
                    if state.sources.get(source) == Some(&job_id) {
                        state.sources.remove(source);
                    }
                }
                match outcome {
                    RunOutcome::Success(stored) => {
                        if state.ready.contains_key(&stored.cache_key) {
                            for source in &job.sources {
                                state.aliases.shift_remove(source);
                                state
                                    .aliases
                                    .insert(source.clone(), stored.cache_key.clone());
                                while state.aliases.len() > self.config.max_source_entries {
                                    state.aliases.shift_remove_index(0);
                                }
                            }
                        }
                        for (_, reader) in job.readers.drain() {
                            state.readers = state.readers.saturating_sub(1);
                            let _ = reader.sender.send(Ok(stored.clone()));
                        }
                    }
                    RunOutcome::Failed(error) => {
                        job.cancellation.cancel();
                        for (_, reader) in job.readers.drain() {
                            state.readers = state.readers.saturating_sub(1);
                            let _ = reader.sender.send(Err(error.clone()));
                        }
                    }
                    RunOutcome::Merged | RunOutcome::Gone => {}
                }
            }
        }
    }

    async fn retain(&self, stored: &Stored) {
        let bytes = stored.output.byte_len();
        if bytes > self.config.max_cached_bytes {
            return;
        }
        let mut state = self.state.lock().await;
        if self.config.max_cached_entries == 0 {
            return;
        }
        while state.ready.len() >= self.config.max_cached_entries
            || state.cached_bytes.saturating_add(bytes) > self.config.max_cached_bytes
        {
            let Some((key, oldest)) = state.ready.shift_remove_index(0) else {
                break;
            };
            state.cached_bytes = state.cached_bytes.saturating_sub(oldest.output.byte_len());
            state.aliases.retain(|_, value| value != &key);
        }
        state.ready.insert(stored.cache_key.clone(), stored.clone());
        state.cached_bytes = state.cached_bytes.saturating_add(bytes);
    }
}

fn fail_locked(state: &mut QueueState, job_id: u64, error: OfficeKitError) {
    let Some(job) = state.jobs.remove(&job_id) else {
        return;
    };
    if job.state == JobState::Queued {
        state.queue.retain(|id| *id != job_id);
    }
    for source in &job.sources {
        if state.sources.get(source) == Some(&job_id) {
            state.sources.remove(source);
        }
    }
    job.cancellation.cancel();
    for (_, reader) in job.readers {
        state.readers = state.readers.saturating_sub(1);
        let _ = reader.sender.send(Err(error.clone()));
    }
}

fn merge_job(state: &mut QueueState, current: u64, existing: u64) {
    let Some(job) = state.jobs.remove(&current) else {
        return;
    };
    let Some(target) = state.jobs.get_mut(&existing) else {
        state.jobs.insert(current, job);
        return;
    };
    if job.priority == OfficeKitPriority::Foreground {
        target.priority = OfficeKitPriority::Foreground;
    }
    for (id, reader) in job.readers {
        target.readers.insert(id, reader);
    }
    let moved_sources: Vec<String> = job.sources.iter().cloned().collect();
    for source in &moved_sources {
        target.sources.insert(source.clone());
    }
    for source in moved_sources {
        state.sources.insert(source, existing);
    }
}

fn cache_hit(state: &mut QueueState, source: &str) -> Option<Stored> {
    let key = state.aliases.get(source)?.clone();
    let Some(stored) = state.ready.shift_remove(&key) else {
        state.aliases.shift_remove(source);
        return None;
    };
    state.ready.insert(key.clone(), stored.clone());
    state.aliases.shift_remove(source);
    state.aliases.insert(source.to_owned(), key);
    Some(stored)
}

fn source_identity(request: &QueueRequest, operation: &str) -> String {
    format!(
        "{}\u{0}{}\u{0}{}\u{0}{operation}",
        request.source.key(),
        request.source.version(),
        request.extension
    )
}

fn reservation(request: &QueueRequest, max_input_bytes: u64) -> u64 {
    request.source.bytes().unwrap_or(max_input_bytes).max(1)
}

fn digest_bytes(extension: &str, operation: &str, bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(extension.as_bytes());
    hasher.update([0]);
    hasher.update(operation.as_bytes());
    hasher.update([0]);
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn result(stored: Stored) -> QueueResult {
    QueueResult {
        output: stored.output,
        cache_key: stored.cache_key,
        generation: stored.generation,
    }
}

fn busy() -> OfficeKitError {
    OfficeKitError::new(
        "busy",
        "The document converter has reached its admission limit.",
    )
}

fn unavailable() -> OfficeKitError {
    OfficeKitError::unavailable("The document converter is unavailable.")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use crate::types::{OfficeKitSource, OfficeOperation, SourceRead};
    use async_trait::async_trait;

    use super::*;

    struct TestSource {
        key: String,
        version: String,
        declared: Option<u64>,
        data: Vec<u8>,
        returned_version: String,
        reads: AtomicUsize,
    }

    impl TestSource {
        fn new(key: &str, data: &[u8]) -> Self {
            Self {
                key: key.to_owned(),
                version: "v1".to_owned(),
                declared: Some(data.len() as u64),
                data: data.to_vec(),
                returned_version: "v1".to_owned(),
                reads: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl OfficeKitSource for TestSource {
        fn key(&self) -> &str {
            &self.key
        }

        fn version(&self) -> &str {
            &self.version
        }

        fn bytes(&self) -> Option<u64> {
            self.declared
        }

        async fn read(
            &self,
            signal: &CancellationToken,
            _max_bytes: u64,
        ) -> Result<SourceRead, OfficeKitError> {
            if signal.is_cancelled() {
                return Err(OfficeKitError::cancelled());
            }
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(SourceRead {
                bytes: self.data.clone(),
                version: self.returned_version.clone(),
            })
        }
    }

    struct TestConverter {
        calls: AtomicUsize,
        gate: Mutex<Option<oneshot::Receiver<()>>>,
        sleep_ms: u64,
        wait_for_cancel: bool,
    }

    impl TestConverter {
        fn new() -> Self {
            Self {
                calls: AtomicUsize::new(0),
                gate: Mutex::new(None),
                sleep_ms: 0,
                wait_for_cancel: false,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl OfficeConverter for TestConverter {
        async fn convert(
            &self,
            bytes: &[u8],
            request: &QueueRequest,
            signal: &CancellationToken,
        ) -> Result<OfficeOperationOutput, OfficeKitError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = self.gate.lock().await.take() {
                tokio::select! {
                    _ = gate => {}
                    () = signal.cancelled() => return Err(OfficeKitError::cancelled()),
                }
            }
            if self.sleep_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.sleep_ms)).await;
            }
            if self.wait_for_cancel {
                signal.cancelled().await;
                return Err(OfficeKitError::cancelled());
            }
            Ok(match &request.operation {
                OfficeOperation::Pdf => OfficeOperationOutput::Pdf {
                    pdf: bytes.to_vec(),
                    missing_fonts: Vec::new(),
                },
                OfficeOperation::Images { dpi, .. } => OfficeOperationOutput::Images {
                    images: Vec::new(),
                    page_count: 1,
                    dpi: dpi.unwrap_or(144),
                    missing_fonts: Vec::new(),
                },
                OfficeOperation::Convert { .. } | OfficeOperation::Recalculate { .. } => {
                    OfficeOperationOutput::File {
                        data: bytes.to_vec(),
                        page_count: None,
                        missing_fonts: Vec::new(),
                    }
                }
            })
        }
    }

    fn config() -> QueueConfig {
        QueueConfig {
            max_input_bytes: 1024,
            max_queued_jobs: 8,
            max_readers: 32,
            max_source_bytes: 4096,
            max_background_conversions: 1,
            max_cached_entries: 8,
            max_cached_bytes: 4096,
            max_source_entries: 64,
            max_concurrent_conversions: 2,
        }
    }

    fn queue(config: QueueConfig, converter: Arc<TestConverter>) -> ConversionQueue {
        ConversionQueue::new(config, OfficeKitGeneration::new("gen"), converter)
    }

    fn request(source: Arc<TestSource>) -> QueueRequest {
        QueueRequest {
            extension: "docx".to_owned(),
            priority: OfficeKitPriority::Foreground,
            source,
            operation: OfficeOperation::Pdf,
        }
    }

    fn background(source: Arc<TestSource>) -> QueueRequest {
        QueueRequest {
            priority: OfficeKitPriority::Background,
            ..request(source)
        }
    }

    #[tokio::test]
    async fn shares_one_conversion_and_copies_the_output() {
        let converter = Arc::new(TestConverter {
            sleep_ms: 30,
            ..TestConverter::new()
        });
        let queue = queue(config(), Arc::clone(&converter));
        let first = Arc::new(TestSource::new("one", b"bytes"));
        let second = Arc::new(TestSource::new("two", b"bytes"));
        let (first_result, second_result) = tokio::join!(
            queue.read(request(first), None),
            queue.read(request(second), None)
        );
        let mut first_result = first_result.expect("first");
        let second_result = second_result.expect("second");
        assert_eq!(converter.calls(), 1);
        assert_eq!(first_result.output, second_result.output);
        first_result.output = OfficeOperationOutput::File {
            data: Vec::new(),
            page_count: None,
            missing_fonts: Vec::new(),
        };
        assert_ne!(first_result.output, second_result.output);
        queue.dispose().await;
    }

    #[tokio::test]
    async fn rejects_a_source_above_max_input_without_reading() {
        let converter = Arc::new(TestConverter::new());
        let queue = queue(config(), Arc::clone(&converter));
        let mut source = TestSource::new("large", b"payload");
        source.declared = Some(2_000);
        let error = queue
            .read(request(Arc::new(source)), None)
            .await
            .expect_err("too large");
        assert_eq!(error.code, "input-too-large");
        assert_eq!(converter.calls(), 0);
    }

    #[tokio::test]
    async fn rejects_a_reader_above_the_limit() {
        let converter = Arc::new(TestConverter::new());
        let (gate, receiver) = oneshot::channel();
        *converter.gate.lock().await = Some(receiver);
        let mut config = config();
        config.max_readers = 1;
        config.max_concurrent_conversions = 1;
        let queue = queue(config, Arc::clone(&converter));
        let running = {
            let queue = queue.clone();
            let source = Arc::new(TestSource::new("one", b"one"));
            tokio::spawn(async move { queue.read(request(source), None).await })
        };
        for _ in 0..100 {
            if converter.calls() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(converter.calls(), 1);
        let error = queue
            .read(request(Arc::new(TestSource::new("two", b"two"))), None)
            .await
            .expect_err("busy");
        assert_eq!(error.code, "busy");
        let _ = gate.send(());
        running.await.expect("task").expect("converted");
        queue.dispose().await;
    }

    #[tokio::test]
    async fn background_conversion_can_be_disabled() {
        let converter = Arc::new(TestConverter::new());
        let mut config = config();
        config.max_background_conversions = 0;
        let queue = queue(config, converter);
        let error = queue
            .read(background(Arc::new(TestSource::new("one", b"one"))), None)
            .await
            .expect_err("busy");
        assert_eq!(error.code, "busy");
        queue.dispose().await;
    }

    #[tokio::test]
    async fn foreground_evicts_a_queued_background_job() {
        let converter = Arc::new(TestConverter::new());
        let (gate, receiver) = oneshot::channel();
        *converter.gate.lock().await = Some(receiver);
        let mut config = config();
        config.max_queued_jobs = 1;
        config.max_concurrent_conversions = 1;
        let queue = queue(config, Arc::clone(&converter));
        let first = {
            let queue = queue.clone();
            let source = Arc::new(TestSource::new("one", b"one"));
            tokio::spawn(async move { queue.read(request(source), None).await })
        };
        for _ in 0..100 {
            if converter.calls() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let background = {
            let queue = queue.clone();
            let source = Arc::new(TestSource::new("two", b"two"));
            tokio::spawn(async move { queue.read(background(source), None).await })
        };
        for _ in 0..100 {
            let status = queue.clone();
            let queued = status.inner.state.lock().await.queue.len();
            drop(status);
            if queued == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let foreground = {
            let queue = queue.clone();
            let source = Arc::new(TestSource::new("three", b"three"));
            tokio::spawn(async move { queue.read(request(source), None).await })
        };
        let evicted = background.await.expect("task").expect_err("evicted");
        assert_eq!(evicted.code, "busy");
        let _ = gate.send(());
        first.await.expect("task").expect("first");
        foreground.await.expect("task").expect("foreground");
        queue.dispose().await;
    }

    #[tokio::test]
    async fn reuses_a_cached_result_without_converting_again() {
        let converter = Arc::new(TestConverter::new());
        let queue = queue(config(), Arc::clone(&converter));
        let source = Arc::new(TestSource::new("one", b"bytes"));
        let first = queue
            .read(request(Arc::clone(&source)), None)
            .await
            .expect("first");
        let second = queue
            .read(request(Arc::clone(&source)), None)
            .await
            .expect("second");
        assert_eq!(converter.calls(), 1);
        assert_eq!(first, second);
        queue.dispose().await;
    }

    #[tokio::test]
    async fn evicts_old_cached_results() {
        let converter = Arc::new(TestConverter::new());
        let mut config = config();
        config.max_cached_entries = 1;
        let queue = queue(config, Arc::clone(&converter));
        queue
            .read(request(Arc::new(TestSource::new("a", b"a"))), None)
            .await
            .expect("a");
        queue
            .read(request(Arc::new(TestSource::new("b", b"b"))), None)
            .await
            .expect("b");
        queue
            .read(request(Arc::new(TestSource::new("a", b"a"))), None)
            .await
            .expect("a again");
        assert_eq!(converter.calls(), 3);
        queue.dispose().await;
    }

    #[tokio::test]
    async fn different_operations_do_not_share() {
        let converter = Arc::new(TestConverter::new());
        let queue = queue(config(), Arc::clone(&converter));
        let source = Arc::new(TestSource::new("one", b"bytes"));
        let mut images = request(Arc::clone(&source));
        images.operation = OfficeOperation::Images {
            renderer: crate::types::DocumentRenderer::Libreoffice,
            pages: Some(vec![1]),
            sheet: None,
            range: None,
            dpi: Some(144),
            max_images: 4,
            max_pixels: 1_000,
            max_dimension: 100,
            max_bytes: 1_000,
        };
        queue.read(images, None).await.expect("images");
        queue.read(request(source), None).await.expect("pdf");
        assert_eq!(converter.calls(), 2);
        queue.dispose().await;
    }

    #[tokio::test]
    async fn rejects_a_source_changed_after_authorization() {
        let converter = Arc::new(TestConverter::new());
        let queue = queue(config(), converter);
        let mut source = TestSource::new("one", b"bytes");
        source.returned_version = "v2".to_owned();
        let error = queue
            .read(request(Arc::new(source)), None)
            .await
            .expect_err("changed");
        assert_eq!(error.code, "source-changed");
        queue.dispose().await;
    }

    #[tokio::test]
    async fn rejects_a_source_over_its_reserved_capacity() {
        let converter = Arc::new(TestConverter::new());
        let queue = queue(config(), converter);
        let mut source = TestSource::new("one", b"two bytes");
        source.declared = Some(1);
        let error = queue
            .read(request(Arc::new(source)), None)
            .await
            .expect_err("reserved");
        assert_eq!(error.code, "input-too-large");
        assert!(error.message.contains("reserved read capacity"));
        queue.dispose().await;
    }

    #[tokio::test]
    async fn cancelling_the_reader_cancels_the_job() {
        let converter = Arc::new(TestConverter {
            wait_for_cancel: true,
            ..TestConverter::new()
        });
        let queue = queue(config(), Arc::clone(&converter));
        let token = CancellationToken::new();
        let reader = {
            let queue = queue.clone();
            let token = token.clone();
            let source = Arc::new(TestSource::new("one", b"one"));
            tokio::spawn(async move { queue.read(request(source), Some(token)).await })
        };
        for _ in 0..100 {
            if converter.calls() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        token.cancel();
        let error = reader.await.expect("task").expect_err("cancelled");
        assert_eq!(error.code, "cancelled");
        queue.dispose().await;
    }

    #[tokio::test]
    async fn dispose_fails_pending_readers_and_refuses_new_ones() {
        let converter = Arc::new(TestConverter {
            wait_for_cancel: true,
            ..TestConverter::new()
        });
        let queue = queue(config(), Arc::clone(&converter));
        let reader = {
            let queue = queue.clone();
            let source = Arc::new(TestSource::new("one", b"one"));
            tokio::spawn(async move { queue.read(request(source), None).await })
        };
        for _ in 0..100 {
            if converter.calls() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        queue.dispose().await;
        let error = reader.await.expect("task").expect_err("disposed");
        assert!(
            matches!(error.code, "unavailable" | "cancelled"),
            "{}",
            error.code
        );
        let error = queue
            .read(request(Arc::new(TestSource::new("two", b"two"))), None)
            .await
            .expect_err("disposed");
        assert_eq!(error.code, "unavailable");
    }
}
