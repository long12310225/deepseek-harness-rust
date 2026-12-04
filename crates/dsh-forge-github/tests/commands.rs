//! Selecting the pull request a parsed `gh` command acts on.

use std::collections::BTreeMap;

use dsh_forge_github::{
    CommandArguments, CommandKind, CommandSelection, github_command_rule, lookup, select,
    select_api_pull_request, select_pull_request,
};

fn arguments(operands: &[&str], values: &[(&str, &str)]) -> CommandArguments {
    CommandArguments {
        operands: operands.iter().map(|value| (*value).to_owned()).collect(),
        values: values
            .iter()
            .map(|(option, value)| ((*option).to_owned(), (*value).to_owned()))
            .collect(),
    }
}

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn url(value: &str) -> Option<CommandSelection> {
    Some(CommandSelection::Url(value.to_owned()))
}

const PULL: &str = "https://ghe.example/octo/demo/pull/5960";

#[test]
fn names_a_pull_request_from_a_number_and_repository() {
    assert_eq!(
        select_pull_request(
            &arguments(&["5960"], &[("--repo", "ghe.example/octo/demo")]),
            &env(&[])
        ),
        url(PULL)
    );
    assert_eq!(
        select_pull_request(
            &arguments(&["5960"], &[("-R", "ghe.example/octo/demo")]),
            &env(&[])
        ),
        url(PULL)
    );
    assert_eq!(
        select_pull_request(
            &arguments(&["5960"], &[("-R", "octo/demo")]),
            &env(&[("GH_HOST", "ghe.example")])
        ),
        url(PULL)
    );
    assert_eq!(
        select_pull_request(
            &arguments(&["5960"], &[("-R", "https://ghe.example/octo/demo.git")]),
            &env(&[])
        ),
        url(PULL)
    );
    assert_eq!(
        select_pull_request(&arguments(&[&format!("{PULL}/files")], &[]), &env(&[])),
        url(PULL)
    );
}

#[test]
fn looks_up_a_number_without_a_host() {
    assert_eq!(
        select_pull_request(
            &arguments(
                &["5960"],
                &[("--repo", "deepseek-harness/deepseek-harness")]
            ),
            &env(&[])
        ),
        Some(CommandSelection::Lookup(lookup(
            "5960",
            Some("deepseek-harness/deepseek-harness")
        )))
    );
    assert_eq!(
        select_pull_request(&arguments(&["5960"], &[]), &env(&[])),
        None
    );
    assert_eq!(
        select_pull_request(
            &arguments(&["12"], &[("--repo", "octo/demo")]),
            &env(&[("GH_HOST", "")])
        ),
        Some(CommandSelection::Lookup(lookup("12", Some("octo/demo"))))
    );
}

#[test]
fn names_nothing_for_an_unsupported_reference() {
    for (operands, values) in [
        (
            vec!["5960", "12"],
            vec![("--repo", "ghe.example/octo/demo")],
        ),
        (vec!["topic"], vec![("--repo", "ghe.example/octo/demo")]),
        (vec!["0"], vec![("--repo", "ghe.example/octo/demo")]),
        (
            vec!["99999999999999999999"],
            vec![("--repo", "ghe.example/octo/demo")],
        ),
        (vec!["5960"], vec![("--repo", "bad/repo/extra/path")]),
        (vec!["5960"], vec![("--repo", "ghe.example/octo/..")]),
        (vec!["5960"], vec![("--repo", "")]),
        (vec!["--json"], vec![("--repo", "ghe.example/octo/demo")]),
    ] {
        let operands: Vec<&str> = operands;
        let values: Vec<(&str, &str)> = values;
        assert_eq!(
            select_pull_request(&arguments(&operands, &values), &env(&[])),
            None,
            "{operands:?} {values:?}"
        );
    }
}

#[test]
fn names_the_pull_request_of_an_api_path() {
    let api = CommandKind::ApiRequest;
    assert_eq!(
        select(
            api,
            &arguments(
                &["repos/octo/demo/pulls/5960"],
                &[("--hostname", "ghe.example")]
            ),
            &env(&[])
        ),
        url(PULL)
    );
    assert_eq!(
        select(
            api,
            &arguments(&["repos/octo/demo/pulls/5960/files"], &[]),
            &env(&[("GH_HOST", "ghe.example")])
        ),
        url(PULL)
    );
    assert_eq!(
        select(
            api,
            &arguments(&["repos/octo/demo/pulls/12"], &[]),
            &env(&[])
        ),
        Some(CommandSelection::Lookup(lookup("12", Some("octo/demo"))))
    );
    for endpoint in [
        "repos/{owner}/{repo}/pulls/12/comments",
        "repos/:owner/:repo/pulls/12",
    ] {
        assert_eq!(
            select(api, &arguments(&[endpoint], &[]), &env(&[])),
            Some(CommandSelection::Lookup(lookup("12", None))),
            "{endpoint}"
        );
    }
    for endpoint in [
        "repos/octo/demo/pulls",
        "repos/octo/demo/issues/7",
        "repos/octo/../pulls/7",
        "repos/oc%20to/demo/pulls/7",
    ] {
        assert_eq!(
            select_api_pull_request(&arguments(&[endpoint], &[]), &env(&[])),
            None,
            "{endpoint}"
        );
    }
    assert_eq!(
        select_api_pull_request(
            &arguments(
                &["repos/octo/demo/pulls/7"],
                &[("--hostname", "https://ghe.example")]
            ),
            &env(&[])
        ),
        None
    );
}

#[test]
fn describes_the_rule() {
    let rule = github_command_rule();
    assert_eq!(rule.id, "gh");
    assert_eq!(rule.version, 2);
    assert_eq!(rule.executable, "gh");
    assert_eq!(rule.creates.len(), 2);
    assert_eq!(rule.references.subcommands[0], vec!["pr", "view"]);
    assert_eq!(rule.api_requests.subcommands[0], vec!["api"]);
    assert_eq!(rule.change_request_path, r"\/pull\/\d+");
    assert_eq!(rule.url_members, vec!["url"]);
}
