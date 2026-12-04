//! GitLab diff versions, comparisons, merge bases, and file text.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use dsh_forge_gitlab::{
    DiffVersion, GitLabApi, GlabError, GlabOutput, GlabRunner, compare_patch, file_text_of,
    is_commit, merge_base_of, newest_version, version_patch,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct Fake {
    outputs: Mutex<VecDeque<Result<GlabOutput, GlabError>>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Fake {
    fn new(outputs: Vec<Result<GlabOutput, GlabError>>) -> Arc<Self> {
        Arc::new(Self {
            outputs: Mutex::new(outputs.into()),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("calls").clone()
    }
}

#[async_trait]
impl GlabRunner for Fake {
    async fn run(
        &self,
        args: &[String],
        _input: Option<Vec<u8>>,
        _cancellation: &CancellationToken,
    ) -> Result<GlabOutput, GlabError> {
        self.calls.lock().expect("calls").push(args.to_vec());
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

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn output(value: Value) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: value.to_string(),
        stderr: String::new(),
    }
}

fn text_output(value: &str) -> GlabOutput {
    GlabOutput {
        exit_code: 0,
        stdout: value.to_owned(),
        stderr: String::new(),
    }
}

#[tokio::test]
async fn finds_the_newest_version_at_the_head() {
    let versions = json!([{
        "id": 12, "head_commit_sha": HEAD,
        "base_commit_sha": "89abcdef0123456789abcdef0123456789abcdef",
        "start_commit_sha": "89abcdef0123456789abcdef0123456789abcdef",
        "real_size": "3"
    }]);
    let fake = Fake::new(vec![Ok(output(versions))]);
    let api = GitLabApi::new(fake);
    let version = newest_version(&api, &reference(), HEAD, &CancellationToken::new())
        .await
        .expect("version");
    assert_eq!(version.id, 12);
    assert_eq!(version.head_commit_sha, HEAD);

    let stale = json!([{
        "id": 12, "head_commit_sha": "89abcdef0123456789abcdef0123456789abcdef",
        "base_commit_sha": HEAD, "start_commit_sha": HEAD, "real_size": null
    }]);
    let fake = Fake::new(vec![Ok(output(stale))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        newest_version(&api, &reference(), HEAD, &CancellationToken::new())
            .await
            .expect_err("stale")
            .code,
        "stale"
    );
    let fake = Fake::new(vec![Ok(output(json!([])))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        newest_version(&api, &reference(), HEAD, &CancellationToken::new())
            .await
            .expect_err("none")
            .code,
        "stale"
    );
}

#[tokio::test]
async fn assembles_a_version_patch_in_path_order() {
    let version = DiffVersion {
        id: 12,
        head_commit_sha: HEAD.to_owned(),
        base_commit_sha: "base".to_owned(),
        start_commit_sha: "start".to_owned(),
        real_size: None,
    };
    let body = json!({"diffs": [
        {"old_path": "b.txt", "new_path": "b.txt", "a_mode": "100644", "b_mode": "100755",
         "new_file": false, "renamed_file": false, "deleted_file": false, "diff": "@@ -1 +1 @@\n-x\n+y\n"},
        {"old_path": "a.txt", "new_path": "a.txt", "a_mode": "100644", "b_mode": "100644",
         "new_file": true, "renamed_file": false, "deleted_file": false, "diff": "@@ -0,0 +1 @@\n+z\n"}
    ]});
    let fake = Fake::new(vec![Ok(output(body))]);
    let api = GitLabApi::new(fake);
    let patch = version_patch(&api, &reference(), &version, &CancellationToken::new())
        .await
        .expect("patch");
    assert!(patch.find("diff --git a/a.txt").unwrap() < patch.find("diff --git a/b.txt").unwrap());
    assert!(patch.contains("new file mode 100644"));
    assert!(patch.contains("old mode 100644\nnew mode 100755"));
    assert!(patch.contains("@@ -1 +1 @@\n-x\n+y\n"));
}

#[tokio::test]
async fn refuses_a_truncated_version_and_a_collapsed_file() {
    let version = DiffVersion {
        id: 12,
        head_commit_sha: HEAD.to_owned(),
        base_commit_sha: "base".to_owned(),
        start_commit_sha: "start".to_owned(),
        real_size: Some("100+".to_owned()),
    };
    let fake = Fake::new(Vec::new());
    let api = GitLabApi::new(fake);
    assert_eq!(
        version_patch(&api, &reference(), &version, &CancellationToken::new())
            .await
            .expect_err("too large")
            .code,
        "too-large"
    );

    let version = DiffVersion {
        real_size: None,
        ..version
    };
    let body = json!({"diffs": [{
        "old_path": "a", "new_path": "a", "a_mode": null, "b_mode": null,
        "new_file": false, "renamed_file": false, "deleted_file": false,
        "diff": "", "collapsed": true
    }]});
    let fake = Fake::new(vec![
        Ok(output(body)),
        Ok(text_output("old\n")),
        Ok(text_output("new\n")),
    ]);
    let api = GitLabApi::new(fake);
    let patch = version_patch(&api, &reference(), &version, &CancellationToken::new())
        .await
        .expect("collapsed diff");
    assert!(patch.contains("--- a/a"));
    assert!(patch.contains("+++ b/a"));
    assert!(patch.contains("-old"));
    assert!(patch.contains("+new"));
}

#[tokio::test]
async fn compares_commits_and_reads_merge_bases_and_text() {
    let body = json!({"diffs": [{
        "old_path": "a", "new_path": "a", "a_mode": null, "b_mode": null,
        "new_file": false, "renamed_file": false, "deleted_file": false, "diff": "patch"
    }], "compare_timeout": false});
    let fake = Fake::new(vec![
        Ok(output(body)),
        Ok(output(json!({"id": HEAD}))),
        Ok(text_output("file text\n")),
    ]);
    let api = GitLabApi::new(fake.clone());
    assert_eq!(
        compare_patch(
            &api,
            &reference(),
            "base",
            "head",
            &CancellationToken::new()
        )
        .await
        .expect("patch"),
        "diff --git a/a b/a\npatch\n"
    );
    assert_eq!(
        merge_base_of(
            &api,
            &reference(),
            "base",
            "head",
            &CancellationToken::new()
        )
        .await
        .expect("merge base"),
        HEAD
    );
    assert_eq!(
        file_text_of(
            &api,
            &reference(),
            HEAD,
            "docs/a b.md",
            &CancellationToken::new()
        )
        .await
        .expect("text"),
        "file text\n"
    );
    assert!(fake.calls()[2][3].contains("docs%2Fa%20b.md"));

    let fake = Fake::new(vec![Ok(output(
        json!({"diffs": [], "compare_timeout": true}),
    ))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        compare_patch(
            &api,
            &reference(),
            "base",
            "head",
            &CancellationToken::new()
        )
        .await
        .expect_err("timeout")
        .code,
        "too-large"
    );
    let fake = Fake::new(vec![Ok(output(json!({"id": "abc"})))]);
    let api = GitLabApi::new(fake);
    assert_eq!(
        merge_base_of(&api, &reference(), "a", "b", &CancellationToken::new())
            .await
            .expect_err("bad id")
            .message,
        "GitLab named no full merge base commit"
    );
}

#[test]
fn checks_commit_shapes() {
    assert!(is_commit(HEAD));
    assert!(is_commit(&"a".repeat(64)));
    assert!(!is_commit("abc"));
    assert!(!is_commit(&"g".repeat(40)));
}

#[tokio::test]
async fn reads_the_files_of_a_version() {
    let body = json!({
        "base_commit_sha": "base", "head_commit_sha": HEAD,
        "diffs": [
            {"old_path": "a", "new_path": "a", "diff": "patch"},
            {"old_path": "old", "new_path": "new", "diff": ""}
        ]
    });
    let fake = Fake::new(vec![Ok(output(body))]);
    let api = GitLabApi::new(fake.clone());
    let files = dsh_forge_gitlab::version_files(&api, &reference(), 12, &CancellationToken::new())
        .await
        .expect("files");
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].diff, "patch");
    assert_eq!(files[1].new_path, "new");
    assert!(fake.calls()[0][3].contains("versions/12?unidiff=true"));
}

#[tokio::test]
async fn compares_a_collapsed_file_while_reading_version_files() {
    let body = json!({
        "base_commit_sha": "base", "head_commit_sha": HEAD,
        "diffs": [{
            "old_path": "a", "new_path": "a", "diff": "", "collapsed": true,
            "new_file": false, "deleted_file": false
        }]
    });
    let fake = Fake::new(vec![
        Ok(output(body)),
        Ok(text_output("old\n")),
        Ok(text_output("new\n")),
    ]);
    let api = GitLabApi::new(fake);
    let files = dsh_forge_gitlab::version_files(&api, &reference(), 12, &CancellationToken::new())
        .await
        .expect("files");
    assert!(files[0].diff.contains("--- a/a"));
    assert!(files[0].diff.contains("-old"));
    assert!(files[0].diff.contains("+new"));
}
