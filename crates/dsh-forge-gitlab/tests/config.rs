//! GitLab provider configuration validation.

use dsh_forge::MAX_TIMER_DELAY_MS;
use dsh_forge_gitlab::{GitLabConfig, GitLabConfigError};

#[test]
fn matches_the_provider_defaults() {
    let config = GitLabConfig::default();
    assert_eq!(config.glab_command, "glab");
    assert_eq!(config.hosts, vec!["gitlab.com"]);
    assert_eq!(config.timeout_ms, 30_000);
    assert_eq!(config.max_output_bytes, 8_388_608);
    assert_eq!(config.max_review_threads, 1_000);
    assert_eq!(config.max_commits, 250);
    assert_eq!(config.status_batch_size, 1);
    assert_eq!(config.max_concurrent_requests, 4);
    assert_eq!(config.max_cached_version_bytes, 16_777_216);
    assert_eq!(config.validate(), Ok(()));
}

#[test]
fn refuses_invalid_values() {
    let config = GitLabConfig {
        glab_command: " ".to_owned(),
        ..GitLabConfig::default()
    };
    assert_eq!(config.validate(), Err(GitLabConfigError::EmptyCommand));
    let config = GitLabConfig {
        timeout_ms: MAX_TIMER_DELAY_MS + 1,
        ..GitLabConfig::default()
    };
    assert_eq!(config.validate(), Err(GitLabConfigError::Timeout));
    let config = GitLabConfig {
        max_concurrent_requests: 0,
        ..GitLabConfig::default()
    };
    assert_eq!(
        config.validate(),
        Err(GitLabConfigError::Positive {
            key: "maxConcurrentRequests"
        })
    );
    let config = GitLabConfig {
        hosts: Vec::new(),
        ..GitLabConfig::default()
    };
    assert_eq!(config.validate(), Err(GitLabConfigError::NoHosts));
    let config = GitLabConfig {
        hosts: vec!["-bad".to_owned()],
        ..GitLabConfig::default()
    };
    assert_eq!(
        config.validate(),
        Err(GitLabConfigError::Host {
            host: "-bad".to_owned()
        })
    );
}
