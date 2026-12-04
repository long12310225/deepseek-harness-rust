//! Reading merge-request descriptions and upload addresses.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use dsh_forge_gitlab::{
    GitLabApi, GlabError, GlabOutput, GlabRunner, read_description, with_upload_addresses,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct Fake {
    outputs: Mutex<VecDeque<Result<GlabOutput, GlabError>>>,
}

impl Fake {
    fn new(outputs: Vec<Result<GlabOutput, GlabError>>) -> Arc<Self> {
        Arc::new(Self {
            outputs: Mutex::new(outputs.into()),
        })
    }
}

#[async_trait]
impl GlabRunner for Fake {
    async fn run(
        &self,
        _args: &[String],
        _input: Option<Vec<u8>>,
        _cancellation: &CancellationToken,
    ) -> Result<GlabOutput, GlabError> {
        self.outputs
            .lock()
            .expect("outputs")
            .pop_front()
            .expect("output")
    }
}

fn reference() -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitLab,
            host: "gitlab.com".to_owned(),
            owner: "group/sub".to_owned(),
            name: "app".to_owned(),
        },
        number: 4,
    }
}

fn response(merge: serde_json::Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: json!({"data": {"project": {
            "id": "gid://gitlab/Project/42",
            "mergeRequest": merge
        }}})
        .to_string(),
        stderr: String::new(),
    }
}

#[tokio::test]
async fn reads_the_description_labels_and_uploads() {
    let upload = "0123456789abcdef0123456789abcdef";
    let body =
        format!("![shot](/uploads/{upload}/shot.png) and <img src=\"/uploads/{upload}/shot.png\">");
    let fake = Fake::new(vec![Ok(response(json!({
        "description": body,
        "createdAt": "2026-01-01T00:00:00Z",
        "labels": {"count": 3, "nodes": [
            {"title": "ready", "color": "#ABCDEF"},
            {"title": "odd", "color": "nope"}
        ]}
    })))]);
    let api = GitLabApi::new(fake);
    let description = read_description(&api, &reference(), &CancellationToken::new())
        .await
        .expect("description");
    assert_eq!(
        description.body,
        format!(
            "![shot](https://gitlab.com/-/project/42/uploads/{upload}/shot.png) and <img src=\"https://gitlab.com/-/project/42/uploads/{upload}/shot.png\">"
        )
    );
    assert_eq!(description.labels[0].name, "ready");
    assert_eq!(description.labels[0].color.as_deref(), Some("abcdef"));
    assert_eq!(description.labels[1].color, None);
    assert!(description.labels_truncated);
    assert!(description.images.is_empty());
    assert_eq!(description.created_at, "2026-01-01T00:00:00Z");
}

#[tokio::test]
async fn maps_an_empty_description_and_failures() {
    let fake = Fake::new(vec![Ok(response(json!({
        "description": null,
        "createdAt": "t",
        "labels": {"count": 0, "nodes": []}
    })))]);
    let api = GitLabApi::new(fake);
    let description = read_description(&api, &reference(), &CancellationToken::new())
        .await
        .expect("description");
    assert_eq!(description.body, "");
    assert!(!description.labels_truncated);

    let fake = Fake::new(vec![Ok(json_output(json!({"data": {"project": null}})))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_description(&api, &reference(), &CancellationToken::new())
            .await
            .expect_err("missing")
            .code,
        "not-found"
    );

    let fake = Fake::new(vec![Ok(json_output(
        json!({"data": {"project": {"id": "bad"}}}),
    ))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        read_description(&api, &reference(), &CancellationToken::new())
            .await
            .expect_err("malformed")
            .message,
        "unexpected GitLab response to the description read"
    );
}

fn json_output(value: serde_json::Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: value.to_string(),
        stderr: String::new(),
    }
}

#[test]
fn rewrites_upload_addresses() {
    let upload = "0123456789abcdef0123456789abcdef";
    assert_eq!(
        with_upload_addresses(
            &format!("x ](/uploads/{upload}/a.png) y"),
            "ghe.example",
            "gid://gitlab/Project/7"
        ),
        format!("x ](https://ghe.example/-/project/7/uploads/{upload}/a.png) y")
    );
}
