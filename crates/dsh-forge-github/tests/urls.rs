//! Remote and pull-request URL parsing, matching `urls.spec.ts`.

use dsh_forge::{ChangeRequestRef, Forge, RepositoryRef};
use dsh_forge_github::{
    GitHubLocation, GitHubUrlError, GitHubUrls, checked_repository, encoded_path, is_commit,
    is_segment, parse_pull_request_url, parse_remote_url,
};

fn demo() -> GitHubLocation {
    GitHubLocation {
        host: "github.com".to_owned(),
        owner: "octo".to_owned(),
        name: "demo".to_owned(),
    }
}

#[test]
fn parses_remote_urls() {
    let cases = [
        ("https://github.com/octo/demo.git", demo()),
        ("https://user:secret@GitHub.com/octo/demo", demo()),
        ("http://github.com/octo/demo/", demo()),
        ("ssh://git@github.com:22/octo/demo.git", demo()),
        (
            "https://ghe.example.com:8443/team/repo.git",
            GitHubLocation {
                host: "ghe.example.com:8443".to_owned(),
                owner: "team".to_owned(),
                name: "repo".to_owned(),
            },
        ),
        (
            "http://ghe.example.com:8080/team/repo",
            GitHubLocation {
                host: "ghe.example.com:8080".to_owned(),
                owner: "team".to_owned(),
                name: "repo".to_owned(),
            },
        ),
        (
            "SSH://git@ghe.example.com:7999/team/repo.git",
            GitHubLocation {
                host: "ghe.example.com".to_owned(),
                owner: "team".to_owned(),
                name: "repo".to_owned(),
            },
        ),
        ("git://github.com/octo/demo", demo()),
        ("git@github.com:octo/demo.git", demo()),
        ("github.com:octo/demo.git", demo()),
        (
            "  git@ghe.corp.example:team/svc.GIT  ",
            GitHubLocation {
                host: "ghe.corp.example".to_owned(),
                owner: "team".to_owned(),
                name: "svc".to_owned(),
            },
        ),
        (
            "https://github.com/octo/my.repo-name_1.git",
            GitHubLocation {
                host: "github.com".to_owned(),
                owner: "octo".to_owned(),
                name: "my.repo-name_1".to_owned(),
            },
        ),
    ];
    for (url, expected) in cases {
        assert_eq!(parse_remote_url(url), Some(expected), "{url}");
    }
}

#[test]
fn rejects_other_remote_shapes() {
    for url in [
        "https://github.com/octo",
        "https://github.com/octo/demo/extra",
        "/local/path/repo.git",
        "file:///tmp/repo.git",
        "C:/repo",
        "git@github.com:octo/../demo",
        "git@github.com:../demo",
        "https://github.com/oc to/demo",
        "not a url",
    ] {
        assert_eq!(parse_remote_url(url), None, "{url}");
    }
    assert!(!is_segment("."));
    assert!(!is_segment(".."));
    assert!(is_segment("demo.js"));
}

#[test]
fn parses_pull_request_urls() {
    let (location, number) =
        parse_pull_request_url("https://ghe.example.com:8443/team/repo/pull/1")
            .expect("custom port");
    assert_eq!(
        location,
        GitHubLocation {
            host: "ghe.example.com:8443".to_owned(),
            owner: "team".to_owned(),
            name: "repo".to_owned(),
        }
    );
    assert_eq!(number, 1);
    let cases = [
        ("https://github.com/octo/demo/pull/12", demo(), 12),
        (
            "https://GITHUB.com/octo/demo/pull/12/files?diff=split#top",
            demo(),
            12,
        ),
        (
            "http://ghe.corp.example/team/svc/pull/3",
            GitHubLocation {
                host: "ghe.corp.example".to_owned(),
                owner: "team".to_owned(),
                name: "svc".to_owned(),
            },
            3,
        ),
    ];
    for (url, location, number) in cases {
        assert_eq!(
            parse_pull_request_url(url),
            Some((location, number)),
            "{url}"
        );
    }
    for url in [
        "https://github.com/octo/demo/issues/12",
        "https://github.com/octo/demo/pull/0",
        "https://github.com/octo/demo/pull/99999999999999999999",
        "https://github.com/o o/demo/pull/1",
        "https://github.com/octo/demo/pulls/1",
    ] {
        assert_eq!(parse_pull_request_url(url), None, "{url}");
    }
}

fn reference(host: &str, owner: &str, name: &str, number: u64) -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: host.to_owned(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        number,
    }
}

#[test]
fn urls_dispatch_only_through_served_hosts() {
    let urls = GitHubUrls::new(["GitHub.com".to_owned()]);
    let repository = urls
        .repository_from_remote("git@github.com:octo/demo.git")
        .expect("repository");
    assert_eq!(repository.owner, "octo");
    assert_eq!(repository.name, "demo");
    assert!(
        urls.repository_from_remote("https://ghe.example.com/octo/demo")
            .is_none()
    );
    let change = urls
        .change_request_from_url("https://github.com/octo/demo/pull/7/files")
        .expect("change");
    assert_eq!(change.number, 7);
    assert!(
        urls.change_request_from_url("https://ghe.example.com/octo/demo/pull/7")
            .is_none()
    );
    assert_eq!(
        urls.change_request_url(&reference("github.com", "octo", "demo", 7)),
        "https://github.com/octo/demo/pull/7"
    );
    assert_eq!(
        urls.file_url(
            &reference("github.com", "octo", "demo", 7),
            "abc",
            "src/a b/ü.rs"
        ),
        "https://github.com/octo/demo/blob/abc/src/a%20b/%C3%BC.rs"
    );
}

#[test]
fn validates_inlined_parts() {
    assert!(is_commit("0123456789abcdef0123456789abcdef01234567"));
    assert!(is_commit(
        "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF"
    ));
    assert!(!is_commit("abc"));
    assert_eq!(
        checked_repository(&reference("github.com", "o o", "demo", 1)),
        Err(GitHubUrlError::InvalidRepository("o o/demo".to_owned()))
    );
    assert_eq!(
        checked_repository(&reference("github.com", "octo", "demo", 0)),
        Err(GitHubUrlError::InvalidNumber(0))
    );
    assert!(checked_repository(&reference("github.com", "octo", "demo", 1)).is_ok());
    assert_eq!(encoded_path("a/b c"), "a/b%20c");
}
