use super::*;

fn reference() -> ChangeRequestRef {
    ChangeRequestRef {
        repository: RepositoryRef {
            forge: Forge::GitHub,
            host: "GitHub.com".to_owned(),
            owner: "Owner".to_owned(),
            name: "Repo".to_owned(),
        },
        number: 42,
    }
}

fn brief(
    state: ChangeRequestState,
    mergeability: Mergeability,
    checks: ChecksRollup,
) -> ChangeRequestBrief {
    ChangeRequestBrief {
        state,
        mergeability,
        checks_rollup: checks,
    }
}

const INTERVALS: PollIntervals = PollIntervals {
    active_interval_ms: 1_000,
    idle_interval_ms: 4_000,
    max_backoff_ms: 16_000,
};

#[test]
fn lowercases_the_canonical_change_request_key() {
    assert_eq!(
        change_request_key(&reference()),
        "github:github.com/owner/repo#42"
    );
}

#[test]
fn chooses_the_active_or_idle_interval_and_stops_after_merge() {
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Open,
                Mergeability::Mergeable,
                ChecksRollup::Pending
            ),
            INTERVALS,
            false
        ),
        Some(1_000)
    );
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Open,
                Mergeability::Mergeable,
                ChecksRollup::Success
            ),
            INTERVALS,
            false
        ),
        Some(4_000)
    );
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Closed,
                Mergeability::Conflicting,
                ChecksRollup::Failure
            ),
            INTERVALS,
            false
        ),
        Some(4_000)
    );
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Merged,
                Mergeability::Mergeable,
                ChecksRollup::Success
            ),
            INTERVALS,
            false
        ),
        None
    );
}

#[test]
fn gives_an_unknown_mergeability_one_active_poll() {
    let unknown = brief(
        ChangeRequestState::Open,
        Mergeability::Unknown,
        ChecksRollup::Success,
    );
    assert_eq!(next_poll_delay(unknown, INTERVALS, false), Some(1_000));
    assert_eq!(next_poll_delay(unknown, INTERVALS, true), Some(4_000));
    assert_eq!(
        next_poll_delay(
            brief(
                ChangeRequestState::Open,
                Mergeability::Mergeable,
                ChecksRollup::Success
            ),
            INTERVALS,
            false
        ),
        Some(4_000)
    );
}

#[test]
fn doubles_failure_backoff_up_to_the_maximum() {
    for (failures, expected) in [
        (0, 1_000),
        (1, 2_000),
        (2, 4_000),
        (3, 8_000),
        (4, 16_000),
        (9, 16_000),
    ] {
        assert_eq!(backoff_delay(failures, INTERVALS), expected, "{failures}");
    }
}
