//! GitLab URLs, matching `urls.spec.ts`.

use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use dsh_forge_gitlab::{
    GitLabLocation, GitLabUrlError, GitLabUrls, avatar_url_of, checked_project, encoded_path,
    is_segment, merge_request_path, parse_issue_url, parse_merge_request_url, parse_remote_url,
    repository_of,
};

fn location(host: &str, owner: &str, name: &str) -> GitLabLocation {
    GitLabLocation {
        host: host.to_owned(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    }
}

#[test]
fn parses_remote_urls() {
    let cases = [
        (
            "https://gitlab.com/group/app.git",
            location("gitlab.com", "group", "app"),
        ),
        (
            "https://user@GitLab.Example.test:8443/group/sub/app/",
            location("gitlab.example.test:8443", "group/sub", "app"),
        ),
        (
            "ssh://git@gitlab.example.test:8022/group/sub/app.git",
            location("gitlab.example.test", "group/sub", "app"),
        ),
        (
            "git://gitlab.example.test/group/app",
            location("gitlab.example.test", "group", "app"),
        ),
        (
            "git@gitlab.example.test:group/sub/app.git",
            location("gitlab.example.test", "group/sub", "app"),
        ),
    ];
    for (url, expected) in cases {
        assert_eq!(parse_remote_url(url), Some(expected), "{url}");
    }
    for url in [
        "/local/repo",
        "https://gitlab.com/app",
        "https://gitlab.com/group/../app",
        "git@gitlab.com:group/a b",
        "file:///srv/app.git",
    ] {
        assert_eq!(parse_remote_url(url), None, "{url}");
    }
}

#[test]
fn parses_merge_request_and_issue_urls() {
    assert_eq!(
        parse_merge_request_url(
            "https://GitLab.example.test/group/sub/app/-/merge_requests/12/diffs?view=inline#note_1"
        ),
        Some((location("gitlab.example.test", "group/sub", "app"), 12))
    );
    assert_eq!(
        parse_merge_request_url("https://gitlab.com/group/app/-/merge_requests/3"),
        Some((location("gitlab.com", "group", "app"), 3))
    );
    for url in [
        "https://gitlab.com/group/app/merge_requests/3",
        "https://gitlab.com/app/-/merge_requests/3",
        "https://gitlab.com/group/app/-/merge_requests/0",
        "https://gitlab.com/group/app/-/merge_requests/99999999999999999999",
        "https://gitlab.com/group/app/-/issues/3",
    ] {
        assert_eq!(parse_merge_request_url(url), None, "{url}");
    }
    assert_eq!(
        parse_issue_url("https://gitlab.com/group/app/-/issues/7"),
        Some((location("gitlab.com", "group", "app"), 7))
    );
    assert_eq!(
        parse_issue_url("https://gitlab.com/group/sub/app/-/work_items/8#note"),
        Some((location("gitlab.com", "group/sub", "app"), 8))
    );
    assert_eq!(parse_issue_url("https://gitlab.com/app/-/issues/7"), None);
    assert_eq!(
        parse_issue_url("https://gitlab.com/group/app/issues/7"),
        None
    );
}

fn merge(number: u64, owner: &str, name: &str) -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitLab,
            host: "gitlab.com".to_owned(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        number,
    }
}

#[test]
fn validates_and_encodes_project_paths() {
    let reference = merge(4, "group/sub", "app");
    assert_eq!(
        checked_project(&reference).expect("project"),
        "group/sub/app"
    );
    assert_eq!(
        merge_request_path(&reference).expect("path"),
        "projects/group%2Fsub%2Fapp/merge_requests/4"
    );
    assert_eq!(
        repository_of(&location("gitlab.com", "group", "app")),
        RepositoryRef {
            forge: Forge::GitLab,
            host: "gitlab.com".to_owned(),
            owner: "group".to_owned(),
            name: "app".to_owned(),
        }
    );
    assert_eq!(
        checked_project(&merge(1, "group/..", "app")),
        Err(GitLabUrlError::Project("group/../app".to_owned()))
    );
    assert_eq!(
        checked_project(&merge(1, "group/sub", "a b")),
        Err(GitLabUrlError::Project("group/sub/a b".to_owned()))
    );
    assert_eq!(
        checked_project(&merge(0, "group/sub", "app")),
        Err(GitLabUrlError::Number(0))
    );
}

#[test]
fn encodes_paths_and_supports_the_url_layer() {
    assert_eq!(encoded_path("docs/a b/#1.md"), "docs/a%20b/%231.md");
    assert!(is_segment("app.v2"));
    assert!(!is_segment("."));
    assert!(!is_segment(".."));
    assert!(!is_segment("a/b"));
    let urls = GitLabUrls::new(["GitLab.com".to_owned()]);
    let reference = urls
        .repository_from_remote("git@gitlab.com:group/sub/app.git")
        .expect("repository");
    assert_eq!(reference.owner, "group/sub");
    assert!(
        urls.repository_from_remote("git@ghe.example:group/app.git")
            .is_none()
    );
    let change = urls
        .change_request_from_url("https://gitlab.com/group/sub/app/-/merge_requests/3/diffs")
        .expect("change");
    assert_eq!(change.number, 3);
    assert_eq!(
        urls.change_request_url(&merge(3, "group/sub", "app")),
        "https://gitlab.com/group/sub/app/-/merge_requests/3"
    );
    assert_eq!(
        urls.file_url(&merge(3, "group/sub", "app"), "abc", "docs/a b.md"),
        "https://gitlab.com/group/sub/app/-/blob/abc/docs/a%20b.md"
    );
    assert_eq!(
        avatar_url_of("gitlab.com", Some("/uploads/a.png")).as_deref(),
        Some("https://gitlab.com/uploads/a.png")
    );
    assert_eq!(
        avatar_url_of("gitlab.com", Some("https://cdn/a.png")).as_deref(),
        Some("https://cdn/a.png")
    );
    assert_eq!(avatar_url_of("gitlab.com", None), None);
}
