//! Publication order and shutdown of the credential-derived availability.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dsh_text_to_speech::{
    SynthesisAvailability, SynthesisAvailabilitySource, SynthesisUnavailableReason,
};
use dsh_text_to_speech_deepseek::{CredentialAvailability, Inspect};
use tokio::sync::oneshot;

enum Step {
    Ready,
    Failed(&'static str),
    Pending(oneshot::Receiver<SynthesisAvailability>),
}

fn scripted(steps: Vec<Step>) -> Arc<CredentialAvailability> {
    let queue = Arc::new(Mutex::new(steps.into_iter().collect::<VecDeque<_>>()));
    let inspect: Inspect = Arc::new(move || {
        let step = queue
            .lock()
            .expect("script lock")
            .pop_front()
            .expect("scripted inspection");
        Box::pin(async move {
            match step {
                Step::Ready => Ok(SynthesisAvailability::Ready),
                Step::Failed(message) => Err(message.to_owned()),
                Step::Pending(receiver) => Ok(receiver.await.expect("pending result")),
            }
        })
    });
    CredentialAvailability::new(inspect)
}

fn unavailable() -> SynthesisAvailability {
    SynthesisAvailability::Unavailable {
        reason: SynthesisUnavailableReason::SignInRequired,
    }
}

#[tokio::test]
async fn starts_unavailable_publishes_each_inspection_and_reports_rejections() {
    let availability = scripted(vec![
        Step::Ready,
        Step::Failed("keychain locked"),
        Step::Failed("offline"),
        Step::Ready,
    ]);
    let notified = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&notified);
    let unsubscribe = availability.subscribe(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(availability.snapshot(), unavailable());
    availability.refresh().await;
    assert_eq!(availability.snapshot(), SynthesisAvailability::Ready);
    availability.refresh().await;
    assert_eq!(
        availability.snapshot(),
        SynthesisAvailability::Failed {
            message: "keychain locked".to_owned()
        }
    );
    availability.refresh().await;
    assert_eq!(
        availability.snapshot(),
        SynthesisAvailability::Failed {
            message: "offline".to_owned()
        }
    );
    assert_eq!(notified.load(Ordering::SeqCst), 3);
    unsubscribe();
    availability.refresh().await;
    assert_eq!(availability.snapshot(), SynthesisAvailability::Ready);
    assert_eq!(notified.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn discards_a_replaced_inspection_and_publishes_nothing_once_stopped() {
    let (sender, receiver) = oneshot::channel();
    let availability = scripted(vec![
        Step::Pending(receiver),
        Step::Ready,
        Step::Failed("late"),
    ]);
    let notified = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&notified);
    let _unsubscribe = availability.subscribe(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let stale = tokio::spawn({
        let availability = Arc::clone(&availability);
        async move { availability.refresh().await }
    });
    tokio::task::yield_now().await;
    availability.refresh().await;
    sender
        .send(SynthesisAvailability::Failed {
            message: "stale".to_owned(),
        })
        .expect("send stale result");
    stale.await.expect("stale refresh");
    assert_eq!(availability.snapshot(), SynthesisAvailability::Ready);
    availability.stop();
    availability.refresh().await;
    assert_eq!(availability.snapshot(), SynthesisAvailability::Ready);
    assert_eq!(notified.load(Ordering::SeqCst), 1);
}
