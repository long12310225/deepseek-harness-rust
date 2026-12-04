//! The `gh` command rule that binds pull requests to a Session.
//!
//! Ports the selection half of
//! `packages/experimental/forge-github/src/commands.ts`: given the operands and
//! option values already parsed by a command compiler, it names the pull
//! request a `gh pr …` or `gh api` invocation acts on, or the `gh pr view`
//! lookup that resolves one in the caller's shell.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

/// Command kind the caller parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    /// A `gh pr view|edit|checkout` reference.
    Reference,
    /// A `gh api` request.
    ApiRequest,
}

/// Parsed operands and option values of one command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandArguments {
    /// Positional operands in order.
    pub operands: Vec<String>,
    /// Option/value pairs in order; flags carry an empty value.
    pub values: Vec<(String, String)>,
}

/// What one command names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandSelection {
    /// The pull request URL.
    Url(String),
    /// A `gh pr view` invocation that prints the URL.
    Lookup(Vec<String>),
}

/// One half of the rule: subcommands and option names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContract {
    /// Subcommand chains that select this half.
    pub subcommands: Vec<Vec<String>>,
    /// Options that take a value.
    pub value_options: Vec<String>,
    /// Flags that take none.
    pub flag_options: Vec<String>,
}

/// The GitHub command rule metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubCommandRule {
    /// Rule id.
    pub id: String,
    /// Rule version.
    pub version: u32,
    /// Executable name.
    pub executable: String,
    /// Subcommand chains that create a pull request.
    pub creates: Vec<Vec<String>>,
    /// Reference contract.
    pub references: CommandContract,
    /// API-request contract.
    pub api_requests: CommandContract,
    /// Path fragment naming a pull request.
    pub change_request_path: String,
    /// URL members.
    pub url_members: Vec<String>,
}

static REPOSITORY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:([a-z\d.-]+(?::\d+)?)/)?([a-z\d_-]+)/([a-z\d_.-]+)$").expect("repository")
});
static PULL_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(https?://[^\s/]+/[^\s/]+/[^\s/]+/pull/[1-9]\d*)(?:[/?#].*)?$").expect("pull url")
});
static HOST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z\d.-]+(?::\d+)?$").expect("host"));
static API_PULL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/?repos/([^/\s?#]+)/([^/\s?#]+)/pulls/([1-9]\d*)(?:[/?#].*)?$").expect("api pull")
});
static CURRENT_REPOSITORY: LazyLock<BTreeSet<&'static str>> =
    LazyLock::new(|| BTreeSet::from(["{owner}/{repo}", ":owner/:repo"]));

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// The GitHub command rule.
#[must_use]
pub fn github_command_rule() -> GitHubCommandRule {
    GitHubCommandRule {
        id: "gh".to_owned(),
        version: 2,
        executable: "gh".to_owned(),
        creates: vec![strings(&["pr", "create"]), strings(&["pr", "new"])],
        references: CommandContract {
            subcommands: vec![
                strings(&["pr", "view"]),
                strings(&["pr", "edit"]),
                strings(&["pr", "checkout"]),
            ],
            value_options: strings(&[
                "--repo",
                "-R",
                "--json",
                "--jq",
                "-q",
                "--template",
                "-t",
                "--title",
                "--body",
                "-b",
                "--body-file",
                "-F",
                "--base",
                "-B",
                "--add-assignee",
                "--add-label",
                "--add-project",
                "--add-reviewer",
                "--milestone",
                "-m",
                "--remove-assignee",
                "--remove-label",
                "--remove-project",
                "--remove-reviewer",
                "--branch",
            ]),
            flag_options: strings(&[
                "--comments",
                "-c",
                "--web",
                "-w",
                "--detach",
                "-d",
                "--force",
                "-f",
                "--recurse-submodules",
                "--remove-milestone",
            ]),
        },
        api_requests: CommandContract {
            subcommands: vec![strings(&["api"])],
            value_options: strings(&[
                "--hostname",
                "--method",
                "-X",
                "--field",
                "-F",
                "--raw-field",
                "-f",
                "--header",
                "-H",
                "--input",
                "--jq",
                "-q",
                "--template",
                "-t",
                "--preview",
                "-p",
                "--cache",
            ]),
            flag_options: strings(&[
                "--include",
                "-i",
                "--paginate",
                "--slurp",
                "--silent",
                "--verbose",
                "--allow-escape-sequences",
            ]),
        },
        change_request_path: r"\/pull\/\d+".to_owned(),
        url_members: strings(&["url"]),
    }
}

/// Select the pull request a parsed command acts on.
#[must_use]
pub fn select(
    kind: CommandKind,
    arguments: &CommandArguments,
    environment: &BTreeMap<String, String>,
) -> Option<CommandSelection> {
    match kind {
        CommandKind::Reference => select_pull_request(arguments, environment),
        CommandKind::ApiRequest => select_api_pull_request(arguments, environment),
    }
}

/// Select the pull request of a `gh pr view|edit|checkout` command.
#[must_use]
pub fn select_pull_request(
    arguments: &CommandArguments,
    environment: &BTreeMap<String, String>,
) -> Option<CommandSelection> {
    if arguments.operands.len() != 1 {
        return None;
    }
    let selector = &arguments.operands[0];
    if let Some(captures) = PULL_URL.captures(selector) {
        return captures
            .get(1)
            .map(|url| CommandSelection::Url(url.as_str().to_owned()));
    }
    if selector.is_empty()
        || !selector.bytes().all(|byte| byte.is_ascii_digit())
        || selector.starts_with('0')
    {
        return None;
    }
    let number = selector.parse::<u64>().ok()?;
    if number == 0 || number > MAX_SAFE_INTEGER {
        return None;
    }
    let repository = arguments
        .values
        .iter()
        .rev()
        .find(|(option, _)| option == "--repo" || option == "-R")
        .map(|(_, value)| value)?;
    let repository = repository
        .strip_prefix("https://")
        .or_else(|| repository.strip_prefix("http://"))
        .unwrap_or(repository);
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    let captures = REPOSITORY.captures(repository)?;
    let owner = captures.get(2)?.as_str();
    let name = captures.get(3)?.as_str();
    if name == "." || name == ".." {
        return None;
    }
    let host = captures
        .get(1)
        .map(|host| host.as_str())
        .or_else(|| environment.get("GH_HOST").map(String::as_str));
    match host {
        Some(host) if HOST.is_match(host) => Some(CommandSelection::Url(format!(
            "https://{host}/{owner}/{name}/pull/{selector}"
        ))),
        _ => Some(CommandSelection::Lookup(lookup(selector, Some(repository)))),
    }
}

/// Select the pull request of a `gh api` REST path.
#[must_use]
pub fn select_api_pull_request(
    arguments: &CommandArguments,
    environment: &BTreeMap<String, String>,
) -> Option<CommandSelection> {
    if arguments.operands.len() != 1 {
        return None;
    }
    let endpoint = &arguments.operands[0];
    let captures = API_PULL.captures(endpoint)?;
    let owner = captures.get(1)?.as_str();
    let name = captures.get(2)?.as_str();
    let number = captures.get(3)?.as_str();
    if number
        .parse::<u64>()
        .ok()
        .is_none_or(|value| value > MAX_SAFE_INTEGER)
    {
        return None;
    }
    if CURRENT_REPOSITORY.contains(format!("{owner}/{name}").as_str()) {
        return Some(CommandSelection::Lookup(lookup(number, None)));
    }
    let repository = format!("{owner}/{name}");
    let captures = REPOSITORY.captures(&repository)?;
    let name = captures.get(3)?.as_str();
    if name == "." || name == ".." {
        return None;
    }
    let host = arguments
        .values
        .iter()
        .rev()
        .find(|(option, _)| option == "--hostname")
        .map(|(_, value)| value.as_str())
        .or_else(|| environment.get("GH_HOST").map(String::as_str));
    match host {
        None => Some(CommandSelection::Lookup(lookup(number, Some(&repository)))),
        Some(host) if HOST.is_match(host) => Some(CommandSelection::Url(format!(
            "https://{host}/{owner}/{name}/pull/{number}"
        ))),
        Some(_) => None,
    }
}

/// A `gh pr view` command that prints one pull request's URL.
#[must_use]
pub fn lookup(number: &str, repository: Option<&str>) -> Vec<String> {
    let mut command = vec![
        "gh".to_owned(),
        "pr".to_owned(),
        "view".to_owned(),
        number.to_owned(),
    ];
    if let Some(repository) = repository {
        command.push("--repo".to_owned());
        command.push(repository.to_owned());
    }
    command.extend(strings(&["--json", "url", "--jq", ".url"]));
    command
}
