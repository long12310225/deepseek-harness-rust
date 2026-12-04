//! Reading a pull request's description and signed image addresses.

use std::sync::Mutex;

use async_trait::async_trait;
use dsh_forge::{ChangeRequestRef, Forge, ForgeFailure, RepositoryRef};
use dsh_forge_github::{DescriptionReadError, GraphqlReader, read_description};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct FakeReader {
    body: Mutex<Option<Value>>,
    calls: Mutex<usize>,
}

impl FakeReader {
    fn new(body: Value) -> Self {
        Self {
            body: Mutex::new(Some(body)),
            calls: Mutex::new(0),
        }
    }
}

#[async_trait]
impl GraphqlReader for FakeReader {
    async fn read(
        &self,
        _args: &[String],
        _cancellation: &CancellationToken,
    ) -> Result<Value, ForgeFailure> {
        *self.calls.lock().expect("calls") += 1;
        Ok(self.body.lock().expect("body").take().expect("body"))
    }
}

fn reference() -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: "github.com".to_owned(),
            owner: "octo".to_owned(),
            name: "demo".to_owned(),
        },
        number: 7,
    }
}

fn body(body: &str, html: &str, total: u64, labels: Value) -> Value {
    json!({
        "data": {"repository": {"pullRequest": {
            "body": body,
            "bodyHTML": html,
            "createdAt": "2026-01-01T00:00:00Z",
            "labels": {"totalCount": total, "nodes": labels}
        }}}
    })
}

#[tokio::test]
async fn reads_the_body_labels_and_creation_time() {
    let reader = FakeReader::new(body(
        "Changes things.",
        "<p>Changes things.</p>",
        3,
        json!([
            {"name": "ready", "color": "ABCDEF"},
            {"name": "odd", "color": "not-a-color"}
        ]),
    ));
    let description = read_description(&reader, &reference(), &CancellationToken::new())
        .await
        .expect("description");
    assert_eq!(description.body, "Changes things.");
    assert_eq!(description.created_at, "2026-01-01T00:00:00Z");
    assert_eq!(description.labels.len(), 2);
    assert_eq!(description.labels[0].name, "ready");
    assert_eq!(description.labels[0].color.as_deref(), Some("abcdef"));
    assert_eq!(description.labels[1].color, None);
    assert!(description.labels_truncated);
    assert!(description.images.is_empty());
    assert_eq!(description.images_expire_at, None);
}

#[tokio::test]
async fn maps_markdown_attachments_to_signed_addresses() {
    let first = "11111111-1111-1111-1111-111111111111";
    let second = "22222222-2222-2222-2222-222222222222";
    let markdown = format!(
        "![a](https://github.com/user-attachments/assets/{first}) ![b](https://github.com/user-attachments/assets/{second})"
    );
    let html = format!(
        "<img src=\"https://github.com/user-attachments/assets/file-{first}.png?jwt=a.eyJleHAiOjE3MDAwMDAwMDB9.sig&amp;foo=1\">\
         <img src=\"https://github.com/user-attachments/assets/file-{second}.jpg?jwt=a.eyJleHAiOjE2MDAwMDAwMDB9.sig\">"
    );
    let reader = FakeReader::new(body(&markdown, &html, 0, json!([])));
    let description = read_description(&reader, &reference(), &CancellationToken::new())
        .await
        .expect("description");
    assert_eq!(
        description.images[&format!("https://github.com/user-attachments/assets/{first}")],
        format!(
            "https://github.com/user-attachments/assets/file-{first}.png?jwt=a.eyJleHAiOjE3MDAwMDAwMDB9.sig&foo=1"
        )
    );
    assert_eq!(
        description.images[&format!("https://github.com/user-attachments/assets/{second}")],
        format!(
            "https://github.com/user-attachments/assets/file-{second}.jpg?jwt=a.eyJleHAiOjE2MDAwMDAwMDB9.sig"
        )
    );
    assert_eq!(
        description.images_expire_at.as_deref(),
        Some("2020-09-13T12:26:40.000Z")
    );
}

#[tokio::test]
async fn ignores_unsigned_attachments_and_unreadable_tokens() {
    let first = "11111111-1111-1111-1111-111111111111";
    let markdown = format!("https://github.com/user-attachments/assets/{first}");
    let html = format!(
        "<img src=\"https://github.com/user-attachments/assets/file-{first}.png?jwt=bad-token\">"
    );
    let reader = FakeReader::new(body(&markdown, &html, 0, json!([])));
    let description = read_description(&reader, &reference(), &CancellationToken::new())
        .await
        .expect("description");
    assert_eq!(description.images.len(), 1);
    assert_eq!(description.images_expire_at, None);

    let reader = FakeReader::new(body(&markdown, "", 0, json!([])));
    let description = read_description(&reader, &reference(), &CancellationToken::new())
        .await
        .expect("description");
    assert!(description.images.is_empty());
}

#[tokio::test]
async fn refuses_a_missing_pull_request_and_an_unexpected_body() {
    let reader = FakeReader::new(json!({"data": {"repository": {"pullRequest": null}}}));
    assert_eq!(
        read_description(&reader, &reference(), &CancellationToken::new())
            .await
            .expect_err("missing"),
        DescriptionReadError::Failure("pull request 7 was not found".to_owned())
    );
    let reader = FakeReader::new(json!({"data": {"repository": {}}}));
    assert_eq!(
        read_description(&reader, &reference(), &CancellationToken::new())
            .await
            .expect_err("malformed"),
        DescriptionReadError::Failure(
            "unexpected GitHub response to the description read".to_owned()
        )
    );
    let reader = FakeReader::new(json!(null));
    let mut invalid = reference();
    invalid.repository.owner = "o o".to_owned();
    assert!(matches!(
        read_description(&reader, &invalid, &CancellationToken::new()).await,
        Err(DescriptionReadError::InvalidRepository(_))
    ));
    assert_eq!(*reader.calls.lock().expect("calls"), 0);
}
