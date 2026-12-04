//! Selecting the merge request a parsed `glab` command names.

use dsh_forge_gitlab::{
    CommandArguments, CommandKind, CommandSelection, command_lookup, gitlab_command_rule, select,
    select_api_merge_request, select_merge_request,
};

fn args(operands: &[&str], values: &[(&str, &str)]) -> CommandArguments {
    CommandArguments {
        operands: operands.iter().map(|value| (*value).to_owned()).collect(),
        values: values
            .iter()
            .map(|(option, value)| ((*option).to_owned(), (*value).to_owned()))
            .collect(),
    }
}

fn url(value: &str) -> Option<CommandSelection> {
    Some(CommandSelection::Url(value.to_owned()))
}

#[test]
fn names_a_merge_request_from_a_url_or_project_url() {
    let merge = "https://gitlab.example/group/sub/demo/-/merge_requests/42";
    for (operands, values) in [
        (vec![merge], vec![]),
        (vec![&format!("{merge}/diffs?view=inline")[..]], vec![]),
        (vec![&format!("{merge}#note_7")[..]], vec![]),
        (
            vec!["42"],
            vec![("-R", "https://gitlab.example/group/sub/demo")],
        ),
        (
            vec!["42"],
            vec![("--repo", "https://gitlab.example/group/sub/demo.git")],
        ),
        (
            vec!["42"],
            vec![("-R", "https://gitlab.example/group/sub/demo/")],
        ),
    ] {
        assert_eq!(
            select_merge_request(&args(&operands, &values)),
            url(merge),
            "{operands:?} {values:?}"
        );
    }
    assert_eq!(
        select_merge_request(&args(
            &["3"],
            &[("-R", "http://gitlab.local:8080/team/app")]
        )),
        url("http://gitlab.local:8080/team/app/-/merge_requests/3")
    );
}

#[test]
fn looks_up_other_repository_forms() {
    for (number, repository) in [
        ("42", "group/sub/demo"),
        ("42", "git@gitlab.example:group/demo.git"),
        ("42", "https://gitlab.example/group/../demo"),
    ] {
        assert_eq!(
            select_merge_request(&args(&[number], &[("-R", repository)])),
            Some(CommandSelection::Lookup(command_lookup(
                number,
                Some(repository)
            )))
        );
    }
}

#[test]
fn names_nothing_for_unsupported_references() {
    for (operands, values) in [
        (vec!["42"], vec![]),
        (vec!["feature"], vec![("-R", "group/demo")]),
        (vec!["1", "2"], vec![("-R", "group/demo")]),
        (vec!["0"], vec![("-R", "group/demo")]),
        (vec!["99999999999999999999"], vec![("-R", "group/demo")]),
    ] {
        assert_eq!(
            select_merge_request(&args(&operands, &values)),
            None,
            "{operands:?} {values:?}"
        );
    }
}

#[test]
fn names_the_merge_request_of_an_api_path() {
    let merge = "https://gitlab.deepseek.com/LegGasai/jyc-test/-/merge_requests/3";
    assert_eq!(
        select_api_merge_request(&args(
            &["projects/LegGasai%2Fjyc-test/merge_requests/3"],
            &[("--hostname", "gitlab.deepseek.com")]
        )),
        url(merge)
    );
    assert_eq!(
        select_api_merge_request(&args(
            &["/api/v4/projects/LegGasai%2Fjyc-test/merge_requests/4/notes?per_page=100"],
            &[("--hostname", "gitlab.example")]
        )),
        url("https://gitlab.example/LegGasai/jyc-test/-/merge_requests/4")
    );
    assert_eq!(
        select(
            CommandKind::ApiRequest,
            &args(
                &[
                    "https://gitlab.example:8443/api/v4/projects/LegGasai%2Fjyc-test/merge_requests/6"
                ],
                &[]
            )
        ),
        url("https://gitlab.example:8443/LegGasai/jyc-test/-/merge_requests/6")
    );
    assert_eq!(
        select_api_merge_request(&args(&["projects/group%2Fsub%2Fapp/merge_requests/7"], &[])),
        Some(CommandSelection::Lookup(command_lookup(
            "7",
            Some("group/sub/app")
        )))
    );
    assert_eq!(
        select_api_merge_request(&args(&["projects/:fullpath/merge_requests/7/diffs"], &[])),
        Some(CommandSelection::Lookup(command_lookup("7", None)))
    );
}

#[test]
fn names_nothing_for_unsupported_api_paths() {
    for (endpoint, values) in [
        ("projects/group%2Fapp/merge_requests", vec![]),
        ("projects/1680/merge_requests/3", vec![]),
        ("projects/group%E0%2Fapp/merge_requests/3", vec![]),
        ("projects/group%2F..%2Fapp/merge_requests/3", vec![]),
        ("projects/group%2Fapp/issues/3", vec![]),
        (
            "projects/group%2Fapp/merge_requests/99999999999999999999",
            vec![],
        ),
    ] {
        assert_eq!(
            select_api_merge_request(&args(&[endpoint], &values)),
            None,
            "{endpoint}"
        );
    }
    assert_eq!(
        select_api_merge_request(&args(
            &["projects/group%2Fapp/merge_requests/3"],
            &[("--hostname", "https://gitlab.example")]
        )),
        None
    );
}

#[test]
fn describes_the_rule() {
    let rule = gitlab_command_rule();
    assert_eq!(rule.id, "glab");
    assert_eq!(rule.version, 2);
    assert_eq!(rule.executable, "glab");
    assert_eq!(rule.creates.len(), 2);
    assert_eq!(rule.references.subcommands[0], vec!["mr", "view"]);
    assert_eq!(rule.api_requests.subcommands[0], vec!["api"]);
    assert_eq!(rule.change_request_path, r"\/-\/merge_requests\/\d+");
    assert_eq!(rule.url_members, vec!["web_url"]);
}
