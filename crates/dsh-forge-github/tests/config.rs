//! GitHub provider configuration validation.

use dsh_forge::MAX_TIMER_DELAY_MS;
use dsh_forge_github::{GitHubConfig, GitHubConfigError};

#[test]
fn matches_the_provider_defaults() {
    let config = GitHubConfig::default();
    assert_eq!(config.gh_command, "gh");
    assert_eq!(config.hosts, vec!["github.com"]);
    assert_eq!(config.timeout_ms, 30_000);
    assert_eq!(config.max_output_bytes, 8_388_608);
    assert_eq!(config.max_review_threads, 1_000);
    assert_eq!(config.snapshot_batch_size, 8);
    assert_eq!(config.brief_batch_size, 25);
    assert_eq!(config.max_commits, 250);
    assert_eq!(config.max_viewed_files, 3_000);
    assert_eq!(config.max_viewer_items, 50);
    assert_eq!(config.validate(), Ok(()));
    let mut enterprise = config.clone();
    enterprise.hosts = vec![
        "github.com".to_owned(),
        "ghe.example.com:8443".to_owned(),
        "ghe.corp".to_owned(),
    ];
    assert_eq!(enterprise.validate(), Ok(()));
}

#[test]
fn refuses_an_empty_command_and_bad_timeout() {
    let config = GitHubConfig {
        gh_command: "  ".to_owned(),
        ..GitHubConfig::default()
    };
    assert_eq!(config.validate(), Err(GitHubConfigError::EmptyCommand));
    let config = GitHubConfig {
        timeout_ms: 0,
        ..GitHubConfig::default()
    };
    assert_eq!(config.validate(), Err(GitHubConfigError::Timeout));
    let config = GitHubConfig {
        timeout_ms: MAX_TIMER_DELAY_MS + 1,
        ..GitHubConfig::default()
    };
    assert_eq!(config.validate(), Err(GitHubConfigError::Timeout));
}

#[test]
fn refuses_non_positive_bounds_and_an_oversized_viewer_page() {
    let config = GitHubConfig {
        snapshot_batch_size: 0,
        ..GitHubConfig::default()
    };
    assert_eq!(
        config.validate(),
        Err(GitHubConfigError::Positive {
            key: "snapshotBatchSize"
        })
    );
    let config = GitHubConfig {
        max_output_bytes: 9_007_199_254_740_992,
        ..GitHubConfig::default()
    };
    assert_eq!(
        config.validate(),
        Err(GitHubConfigError::Positive {
            key: "maxOutputBytes"
        })
    );
    let config = GitHubConfig {
        max_viewer_items: 101,
        ..GitHubConfig::default()
    };
    assert_eq!(config.validate(), Err(GitHubConfigError::ViewerItems));
}

#[test]
fn refuses_empty_and_malformed_hosts() {
    let config = GitHubConfig {
        hosts: Vec::new(),
        ..GitHubConfig::default()
    };
    assert_eq!(config.validate(), Err(GitHubConfigError::NoHosts));
    for host in [
        "-bad.example",
        "bad-.example",
        "bad host",
        "a..b",
        "github.com:",
    ] {
        let config = GitHubConfig {
            hosts: vec![host.to_owned()],
            ..GitHubConfig::default()
        };
        assert_eq!(
            config.validate(),
            Err(GitHubConfigError::Host {
                host: host.to_owned()
            }),
            "{host}"
        );
    }
}
