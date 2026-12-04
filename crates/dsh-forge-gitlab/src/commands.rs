//! The `glab` command rule that binds merge requests to a Session.
//!
//! Ports the selection half of
//! `packages/experimental/forge-gitlab/src/commands.ts`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

/// Command kind the caller parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    /// A `glab mr view|update|checkout` reference.
    Reference,
    /// A `glab api` request.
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
    /// The merge request URL.
    Url(String),
    /// A `glab mr view` invocation that prints the URL.
    Lookup(Vec<String>),
}

/// One half of the rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContract {
    /// Subcommand chains.
    pub subcommands: Vec<Vec<String>>,
    /// Options that take a value.
    pub value_options: Vec<String>,
    /// Flags that take none.
    pub flag_options: Vec<String>,
}

/// The GitLab command rule metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitLabCommandRule {
    /// Rule id.
    pub id: String,
    /// Rule version.
    pub version: u32,
    /// Executable name.
    pub executable: String,
    /// Subcommand chains that create a merge request.
    pub creates: Vec<Vec<String>>,
    /// Reference contract.
    pub references: CommandContract,
    /// API-request contract.
    pub api_requests: CommandContract,
    /// Path fragment naming a merge request.
    pub change_request_path: String,
    /// URL members.
    pub url_members: Vec<String>,
}

static MERGE_REQUEST_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(https?://[^\s/]+/(?:[^\s/]+/)+-/merge_requests/[1-9]\d*)(?:[/?#].*)?$")
        .expect("merge request url")
});
static PROJECT_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(https?://[a-z\d.-]+(?::\d+)?)/((?:[\w.-]+/)+[\w.-]+?)(?:\.git)?/?$")
        .expect("project url")
});
static DOT_SEGMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/(?:\.{1,2}|-)(?:/|$)").expect("dot segment"));
static API_MERGE_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:https?://([^/\s?#]+)/api/v4/|/?(?:api/v4/)?)projects/([^/?#\s]+)/merge_requests/([1-9]\d*)(?:[/?#].*)?$",
    )
    .expect("api merge request")
});
static PROJECT_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w.-]+(?:/[\w.-]+)+$").expect("project path"));
static HOST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z\d.-]+(?::\d+)?$").expect("host"));

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// The GitLab command rule.
#[must_use]
pub fn gitlab_command_rule() -> GitLabCommandRule {
    GitLabCommandRule {
        id: "glab".to_owned(),
        version: 2,
        executable: "glab".to_owned(),
        creates: vec![strings(&["mr", "create"]), strings(&["mr", "new"])],
        references: CommandContract {
            subcommands: vec![
                strings(&["mr", "view"]),
                strings(&["mr", "update"]),
                strings(&["mr", "checkout"]),
            ],
            value_options: strings(&[
                "--repo",
                "-R",
                "--jq",
                "--output",
                "-F",
                "--page",
                "-p",
                "--per-page",
                "-P",
                "--assignee",
                "-a",
                "--description",
                "-d",
                "--label",
                "-l",
                "--milestone",
                "-m",
                "--reviewer",
                "--target-branch",
                "--title",
                "-t",
                "--unlabel",
                "-u",
                "--branch",
                "-b",
                "--set-upstream-to",
            ]),
            flag_options: strings(&[
                "--comments",
                "-c",
                "--resolved",
                "--system-logs",
                "-s",
                "--unresolved",
                "--web",
                "-w",
                "--draft",
                "--fill",
                "-f",
                "--fill-commit-body",
                "--lock-discussion",
                "--ready",
                "-r",
                "--remove-source-branch",
                "--squash-before-merge",
                "--unassign",
                "--unlock-discussion",
                "--wip",
                "--yes",
                "-y",
                "--force",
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
                "--form",
                "--header",
                "-H",
                "--input",
                "--output",
            ]),
            flag_options: strings(&["--include", "-i", "--paginate", "--silent"]),
        },
        change_request_path: r"\/-\/merge_requests\/\d+".to_owned(),
        url_members: strings(&["web_url"]),
    }
}

/// Select the merge request a parsed command names.
#[must_use]
pub fn select(kind: CommandKind, arguments: &CommandArguments) -> Option<CommandSelection> {
    match kind {
        CommandKind::Reference => select_merge_request(arguments),
        CommandKind::ApiRequest => select_api_merge_request(arguments),
    }
}

/// Select the merge request of a `glab mr view|update|checkout` command.
#[must_use]
pub fn select_merge_request(arguments: &CommandArguments) -> Option<CommandSelection> {
    if arguments.operands.len() != 1 {
        return None;
    }
    let selector = &arguments.operands[0];
    if let Some(captures) = MERGE_REQUEST_URL.captures(selector) {
        return captures
            .get(1)
            .map(|url| CommandSelection::Url(url.as_str().to_owned()));
    }
    if !selector.bytes().all(|byte| byte.is_ascii_digit())
        || selector.starts_with('0')
        || selector
            .parse::<u64>()
            .ok()
            .is_none_or(|number| number > MAX_SAFE_INTEGER)
    {
        return None;
    }
    let repository = arguments
        .values
        .iter()
        .rev()
        .find(|(option, _)| option == "--repo" || option == "-R")
        .map(|(_, value)| value)?;
    if let Some(project) = PROJECT_URL.captures(repository)
        && !DOT_SEGMENT.is_match(repository)
    {
        return Some(CommandSelection::Url(format!(
            "{}/{}/-/merge_requests/{selector}",
            project.get(1)?.as_str(),
            project.get(2)?.as_str()
        )));
    }
    Some(CommandSelection::Lookup(lookup(selector, Some(repository))))
}

/// Select the merge request of a `glab api` REST path.
#[must_use]
pub fn select_api_merge_request(arguments: &CommandArguments) -> Option<CommandSelection> {
    if arguments.operands.len() != 1 {
        return None;
    }
    let endpoint = &arguments.operands[0];
    let captures = API_MERGE_REQUEST.captures(endpoint)?;
    let url_host = captures.get(1).map(|host| host.as_str());
    let encoded = captures.get(2)?.as_str();
    let iid = captures.get(3)?.as_str();
    if iid
        .parse::<u64>()
        .ok()
        .is_none_or(|number| number > MAX_SAFE_INTEGER)
    {
        return None;
    }
    if matches!(encoded, ":fullpath" | ":id") {
        return Some(CommandSelection::Lookup(lookup(iid, None)));
    }
    let path = decoded(encoded)?;
    if !PROJECT_PATH.is_match(&path) || DOT_SEGMENT.is_match(&format!("/{path}")) {
        return None;
    }
    let host = url_host.or_else(|| {
        arguments
            .values
            .iter()
            .rev()
            .find(|(option, _)| option == "--hostname")
            .map(|(_, value)| value.as_str())
    });
    match host {
        None => Some(CommandSelection::Lookup(lookup(iid, Some(&path)))),
        Some(host) if HOST.is_match(host) => Some(CommandSelection::Url(format!(
            "https://{host}/{path}/-/merge_requests/{iid}"
        ))),
        Some(_) => None,
    }
}

/// A `glab mr view` command that prints one merge request's web URL.
#[must_use]
pub fn lookup(number: &str, repository: Option<&str>) -> Vec<String> {
    let mut command = vec![
        "glab".to_owned(),
        "mr".to_owned(),
        "view".to_owned(),
        number.to_owned(),
    ];
    if let Some(repository) = repository {
        command.push("--repo".to_owned());
        command.push(repository.to_owned());
    }
    command.extend(strings(&["--output", "json", "--jq", ".web_url"]));
    command
}

fn decoded(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let digits = bytes.get(index + 1..index + 3)?;
            let text = std::str::from_utf8(digits).ok()?;
            output.push(u8::from_str_radix(text, 16).ok()?);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).ok()
}

/// A map of the rule's option names, for callers that index by name.
#[must_use]
pub fn rule_options(rule: &GitLabCommandRule) -> BTreeMap<&str, &str> {
    let mut map = BTreeMap::new();
    for option in &rule.references.value_options {
        map.insert(option.as_str(), "value");
    }
    for option in &rule.references.flag_options {
        map.insert(option.as_str(), "flag");
    }
    for option in &rule.api_requests.value_options {
        map.insert(option.as_str(), "value");
    }
    for option in &rule.api_requests.flag_options {
        map.insert(option.as_str(), "flag");
    }
    map
}
