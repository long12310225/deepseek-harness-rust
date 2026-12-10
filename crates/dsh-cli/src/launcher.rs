//! The `dsh` launcher's argument grammar.
//!
//! Mirrors `apps/cli/src/args.ts` in the pinned oracle: commander parses only
//! the launcher's own flags, and the first token it does not recognize starts
//! the booted app's arguments. Help, version, and usage diagnostics are
//! written before the invocation resolves, so the caller only has to honor the
//! returned exit code.

#![forbid(unsafe_code)]

use crate::help::{LAUNCHER_HELP, PLUGIN_HELP};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The profile templates the installation ships and auto-initializes on first
/// use.
pub const SHIPPED_PROFILES: [&str; 5] = ["acp", "web", "headless", "sdk", "sdk-minimal"];

/// Exit status commander uses for every usage diagnostic.
pub const USAGE_ERROR_EXIT: i32 = 1;

/// A boot of a named profile with the invocation's inner arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileInvocation {
    /// The profile under `$DSH_HOME/profiles` to boot.
    pub profile: String,
    /// Extra patch-list overlays applied after the profile layer, in argv order.
    pub patches: Vec<String>,
    /// Everything after the launcher's own flags, verbatim.
    pub args: Vec<String>,
}

/// Manage a profile's plugins by forwarding the arguments to pnpm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInvocation {
    /// The profile whose plugins to manage.
    pub profile: String,
    /// Raw pnpm arguments, verbatim.
    pub args: Vec<String>,
}

/// Print a composed profile tree and exit without booting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpConfigInvocation {
    /// The profile whose tree is printed.
    pub profile: String,
    /// Omit the profile's user layer and `--patch` overlays.
    pub default_only: bool,
    /// Extra patch overlays, in argv order.
    pub patches: Vec<String>,
}

/// Print declared plugin schemas without mounting the profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpConfigSchemaInvocation {
    /// The profile whose schema is printed.
    pub profile: String,
    /// Extra patch overlays, in argv order.
    pub patches: Vec<String>,
}

/// The resolved `dsh` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    /// Boot a profile with the inner arguments.
    Profile(ProfileInvocation),
    /// Run the interactive configuration wizard.
    Setup {
        /// Raw arguments after the `setup`/`--setup` token.
        args: Vec<String>,
    },
    /// Forward arguments to pnpm inside a profile directory.
    Plugin(PluginInvocation),
    /// Print a composed profile tree and exit.
    DumpConfig(DumpConfigInvocation),
    /// Print declared plugin schemas and exit.
    DumpConfigSchema(DumpConfigSchemaInvocation),
    /// Help, the version, or a usage diagnostic was already written.
    Exit {
        /// Process exit code the caller must use.
        code: i32,
    },
}

/// What a shipped profile can be booted as in this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootableProfile {
    /// The one-shot headless app.
    Headless,
    /// The JSON-RPC stdio SDK app.
    Sdk,
    /// The same app under its minimal bundle name.
    SdkMinimal,
    /// The browser web UI.
    Web,
    /// The ACP app host.
    Acp,
    /// The interactive terminal UI.
    Tui,
}

/// Why a profile exists but cannot be booted by this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedProfile {
    /// The selected profile name.
    pub profile: String,
}

/// A selected profile's boot disposition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileResolution {
    /// A profile this build implements.
    Supported(BootableProfile),
    /// A profile this build does not implement yet.
    Unsupported(UnsupportedProfile),
}

/// Why the selected profile cannot boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    /// No `$DSH_HOME/profiles/<name>` and no shipped template.
    NotFound(String),
    /// A `$DSH_HOME` that cannot be resolved.
    HomeUnavailable,
}

impl ProfileError {
    /// The diagnostic this error prints, without Node's `Error: ` prefix.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NotFound(profile) => format!(
                "dsh: profile \"{profile}\" does not exist; \
                 create it with 'dsh plugin --profile {profile} add <package>'"
            ),
            Self::HomeUnavailable => {
                "dsh: cannot resolve $DSH_HOME; set DSH_HOME to the Harness home".to_owned()
            }
        }
    }
}

/// Parse launcher arguments the way the oracle's commander program does.
///
/// Help, the version, and usage diagnostics are written to `out`/`err`
/// before returning [`Invocation::Exit`].
///
/// # Errors
///
/// Returns the sink's I/O error when writing help or diagnostics fails.
pub fn parse(
    argv: &[String],
    version: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<Invocation> {
    if argv.first().map(String::as_str) == Some("plugin") {
        return parse_plugin(&argv[1..], out, err);
    }
    // `dsh setup` and `dsh --setup` run the configuration wizard directly and
    // never boot a profile.
    if matches!(
        argv.first().map(String::as_str),
        Some("setup") | Some("--setup")
    ) {
        return Ok(Invocation::Setup {
            args: argv[1..].to_vec(),
        });
    }
    // `dsh <name>` abbreviates `dsh --profile <name>`.
    let expanded: Vec<String> = match argv.first() {
        Some(first) if !first.starts_with('-') => {
            let mut expanded = Vec::with_capacity(argv.len() + 1);
            expanded.push("--profile".to_owned());
            expanded.extend_from_slice(argv);
            expanded
        }
        _ => argv.to_vec(),
    };

    let mut profile: Option<String> = None;
    let mut from_default_profile: Option<String> = None;
    let mut patches: Vec<String> = Vec::new();
    let mut dump_config = false;
    let mut dump_default_config = false;
    let mut dump_config_schema = false;
    let mut args: Vec<String> = Vec::new();

    let mut index = 0;
    while index < expanded.len() {
        let argument = expanded[index].as_str();
        if argument == "--" {
            args.extend(expanded[index + 1..].iter().cloned());
            break;
        }
        if argument == "-V" || argument == "--version" {
            writeln!(out, "{version}")?;
            return Ok(Invocation::Exit { code: 0 });
        }
        match match_value(&expanded, &mut index, "--profile") {
            ValueMatch::Missing => {
                return usage(err, "error: option '--profile <name>' argument missing");
            }
            ValueMatch::Value(value) => {
                if profile.is_some() {
                    return usage(
                        err,
                        &format!(
                            "error: option '--profile <name>' argument '{value}' is invalid. \
                             select a profile only once"
                        ),
                    );
                }
                profile = Some(value);
                continue;
            }
            ValueMatch::NotThis => {}
        }
        match match_value(&expanded, &mut index, "--from-default-profile") {
            ValueMatch::Missing => {
                return usage(
                    err,
                    "error: option '--from-default-profile <name>' argument missing",
                );
            }
            ValueMatch::Value(value) => {
                from_default_profile = Some(value);
                continue;
            }
            ValueMatch::NotThis => {}
        }
        match match_value(&expanded, &mut index, "--patch") {
            ValueMatch::Missing => {
                return usage(err, "error: option '--patch <path>' argument missing");
            }
            ValueMatch::Value(value) => {
                patches.push(value);
                continue;
            }
            ValueMatch::NotThis => {}
        }
        match argument {
            "--dump-config" => {
                dump_config = true;
                index += 1;
                continue;
            }
            "--dump-config-schema" => {
                dump_config_schema = true;
                index += 1;
                continue;
            }
            "--dump-default-config" => {
                dump_default_config = true;
                index += 1;
                continue;
            }
            _ => {}
        }
        // An unknown option is passed through with everything after it; a
        // positional token ends launcher parsing the same way.
        args.extend(expanded[index..].iter().cloned());
        break;
    }

    let profile = profile.or_else(|| {
        if argv.is_empty() {
            Some("tui".to_owned())
        } else {
            None
        }
    });
    let Some(profile) = profile else {
        if args
            .iter()
            .any(|argument| argument == "-h" || argument == "--help")
        {
            out.write_all(LAUNCHER_HELP.as_bytes())?;
            return Ok(Invocation::Exit { code: 0 });
        }
        return usage(err, "error: --profile <name> is required");
    };
    if profile.is_empty() {
        return usage(err, "error: --profile needs a name");
    }
    if profile.eq_ignore_ascii_case("desktop") {
        return usage(
            err,
            "error: profile \"desktop\" is managed exclusively by the Electron application",
        );
    }
    if patches.iter().any(String::is_empty) {
        return usage(err, "error: --patch needs a path");
    }
    if from_default_profile.as_deref() == Some("") {
        return usage(err, "error: --from-default-profile needs a name");
    }
    let dumps = [dump_config, dump_default_config, dump_config_schema]
        .into_iter()
        .filter(|selected| *selected)
        .count();
    if dumps > 1 {
        return usage(
            err,
            "error: --dump-config, --dump-default-config, and --dump-config-schema are mutually exclusive",
        );
    }
    if dumps == 1 {
        if !args.is_empty() {
            let quoted = args
                .iter()
                .map(|argument| serde_json::to_string(argument).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(" ");
            return usage(
                err,
                &format!("error: config dumps take no app arguments, got {quoted}"),
            );
        }
        if dump_config_schema {
            return Ok(Invocation::DumpConfigSchema(DumpConfigSchemaInvocation {
                profile,
                patches,
            }));
        }
        if dump_default_config && !patches.is_empty() {
            return usage(
                err,
                "error: --dump-default-config prints the bundle layers and takes no --patch",
            );
        }
        return Ok(Invocation::DumpConfig(DumpConfigInvocation {
            profile,
            default_only: dump_default_config,
            patches,
        }));
    }
    Ok(Invocation::Profile(ProfileInvocation {
        profile,
        patches,
        args,
    }))
}

/// Parse the `dsh plugin` subcommand's arguments.
fn parse_plugin(
    argv: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<Invocation> {
    let mut profile: Option<String> = None;
    let mut args: Vec<String> = Vec::new();
    let mut index = 0;
    while index < argv.len() {
        let argument = argv[index].as_str();
        if argument == "--" {
            args.extend(argv[index + 1..].iter().cloned());
            break;
        }
        if argument == "-h" || argument == "--help" {
            out.write_all(PLUGIN_HELP.as_bytes())?;
            return Ok(Invocation::Exit { code: 0 });
        }
        match match_value(argv, &mut index, "--profile") {
            ValueMatch::Missing => {
                return usage(err, "error: option '--profile <name>' argument missing");
            }
            ValueMatch::Value(value) => {
                if profile.is_some() {
                    return usage(
                        err,
                        &format!(
                            "error: option '--profile <name>' argument '{value}' is invalid. \
                             select a profile only once"
                        ),
                    );
                }
                profile = Some(value);
                continue;
            }
            ValueMatch::NotThis => {}
        }
        // `passThroughOptions` hands pnpm input verbatim once it is not this
        // command's own flag.
        args.extend(argv[index..].iter().cloned());
        break;
    }
    let Some(profile) = profile else {
        return usage(
            err,
            "error: required option '--profile <name>' not specified",
        );
    };
    if profile.is_empty() {
        return usage(err, "error: --profile needs a name");
    }
    if profile.eq_ignore_ascii_case("desktop") {
        return usage(
            err,
            "error: profile \"desktop\" is managed exclusively by the Electron application",
        );
    }
    if args.is_empty() {
        return usage(
            err,
            "error: plugin needs pnpm arguments to forward (e.g. add <package>)",
        );
    }
    Ok(Invocation::Plugin(PluginInvocation { profile, args }))
}

/// Resolve the profile a boot invocation selected.
///
/// # Errors
///
/// Returns [`ProfileError`] when the profile does not exist.
pub fn resolve_profile(profile: &str) -> Result<ProfileResolution, ProfileError> {
    match profile {
        "headless" => Ok(ProfileResolution::Supported(BootableProfile::Headless)),
        "sdk" => Ok(ProfileResolution::Supported(BootableProfile::Sdk)),
        "sdk-minimal" => Ok(ProfileResolution::Supported(BootableProfile::SdkMinimal)),
        // The interactive terminal app is not a shipped Cordis template; it is
        // implemented natively by this build.
        "tui" | "cli" => Ok(ProfileResolution::Supported(BootableProfile::Tui)),
        "web" => Ok(ProfileResolution::Supported(BootableProfile::Web)),
        "acp" => Ok(ProfileResolution::Supported(BootableProfile::Acp)),
        name if SHIPPED_PROFILES.contains(&name) => {
            Ok(ProfileResolution::Unsupported(UnsupportedProfile {
                profile: name.to_owned(),
            }))
        }
        // A custom profile exists once `dsh plugin` initialized it. Its bundle
        // selection names the app host it can boot.
        name => {
            let home = dsh_home().ok_or(ProfileError::HomeUnavailable)?;
            let dir = home.join("profiles").join(name);
            if !dir.join("package.json").is_file() {
                return Err(ProfileError::NotFound(name.to_owned()));
            }
            Ok(custom_profile_resolution(&dir, name))
        }
    }
}

fn custom_profile_resolution(dir: &Path, name: &str) -> ProfileResolution {
    let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else {
        return ProfileResolution::Unsupported(UnsupportedProfile {
            profile: name.to_owned(),
        });
    };
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
        return ProfileResolution::Unsupported(UnsupportedProfile {
            profile: name.to_owned(),
        });
    };
    let bundles: Vec<&str> = manifest
        .get("dsh")
        .and_then(|dsh| dsh.get("profile"))
        .and_then(|profile| profile.get("bundles"))
        .and_then(serde_json::Value::as_array)
        .map(|bundles| {
            bundles
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect()
        })
        .unwrap_or_default();
    let kind = if bundles.iter().any(|bundle| bundle.contains("dsh-web-app")) {
        Some(BootableProfile::Web)
    } else if bundles.iter().any(|bundle| bundle.contains("dsh-headless")) {
        Some(BootableProfile::Headless)
    } else if bundles
        .iter()
        .any(|bundle| bundle.contains("dsh-sdk-minimal"))
    {
        Some(BootableProfile::SdkMinimal)
    } else if bundles.iter().any(|bundle| bundle.contains("dsh-sdk-app")) {
        Some(BootableProfile::Sdk)
    } else if bundles.iter().any(|bundle| bundle.contains("dsh-acp-app")) {
        Some(BootableProfile::Acp)
    } else if bundles.iter().any(|bundle| bundle.contains("tui")) {
        Some(BootableProfile::Tui)
    } else {
        None
    };
    kind.map_or_else(
        || {
            ProfileResolution::Unsupported(UnsupportedProfile {
                profile: name.to_owned(),
            })
        },
        ProfileResolution::Supported,
    )
}

/// Resolve `$DSH_HOME`, defaulting to `~/.dsh` like the oracle.
#[must_use]
pub fn dsh_home() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("DSH_HOME").filter(|home| !home.is_empty()) {
        return Some(PathBuf::from(home));
    }
    let user = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(user).join(".dsh"))
}

/// A matched option that consumes the next token (or its `=` suffix).
enum ValueMatch {
    /// The token is not this option.
    NotThis,
    /// The token names this option without a value.
    Missing,
    /// The option's value.
    Value(String),
}

/// Match `flag value` or `flag=value` at `index`, advancing past what it used.
fn match_value(argv: &[String], index: &mut usize, flag: &str) -> ValueMatch {
    let Some(argument) = argv.get(*index) else {
        return ValueMatch::NotThis;
    };
    if argument == flag {
        let Some(value) = argv.get(*index + 1) else {
            // The caller reports the missing value in its own message.
            return ValueMatch::Missing;
        };
        let value = value.clone();
        *index += 2;
        return ValueMatch::Value(value);
    }
    let prefix = format!("{flag}=");
    if let Some(value) = argument.strip_prefix(&prefix) {
        let value = value.to_owned();
        *index += 1;
        return ValueMatch::Value(value);
    }
    ValueMatch::NotThis
}

/// Write a usage diagnostic and return its exit invocation.
fn usage(err: &mut dyn Write, message: &str) -> io::Result<Invocation> {
    writeln!(err, "{message}")?;
    Ok(Invocation::Exit {
        code: USAGE_ERROR_EXIT,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::help::{HEADLESS_HELP, SDK_HELP, SDK_MINIMAL_HELP, SETUP_HELP, TUI_HELP};

    fn parse_rendered(argv: &[&str]) -> (Invocation, String, String) {
        let argv: Vec<String> = argv.iter().map(|value| (*value).to_owned()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let invocation = parse(&argv, "0.2.3-alpha.3", &mut out, &mut err).expect("parse");
        (
            invocation,
            String::from_utf8(out).expect("utf8"),
            String::from_utf8(err).expect("utf8"),
        )
    }

    #[test]
    fn version_prints_the_package_version() {
        let (invocation, out, err) = parse_rendered(&["--version"]);
        assert_eq!(invocation, Invocation::Exit { code: 0 });
        assert_eq!(out, "0.2.3-alpha.3\n");
        assert_eq!(err, "");

        let (invocation, out, _) = parse_rendered(&["-V"]);
        assert_eq!(invocation, Invocation::Exit { code: 0 });
        assert_eq!(out, "0.2.3-alpha.3\n");
    }

    #[test]
    fn bare_help_prints_the_launcher_help() {
        let (invocation, out, err) = parse_rendered(&["--help"]);
        assert_eq!(invocation, Invocation::Exit { code: 0 });
        assert_eq!(out, LAUNCHER_HELP);
        assert!(out.ends_with('\n'));
        assert_eq!(err, "");

        let (invocation, out, _) = parse_rendered(&["-h"]);
        assert_eq!(invocation, Invocation::Exit { code: 0 });
        assert_eq!(out, LAUNCHER_HELP);
    }

    #[test]
    fn no_arguments_boots_the_interactive_terminal() {
        let (invocation, out, err) = parse_rendered(&[]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "tui".to_owned(),
                patches: Vec::new(),
                args: Vec::new(),
            })
        );
        assert_eq!(out, "");
        assert_eq!(err, "");
    }

    #[test]
    fn empty_profile_name_needs_a_name() {
        let (invocation, out, err) = parse_rendered(&["--profile", "", "--help"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(out, "");
        assert_eq!(err, "error: --profile needs a name\n");
    }

    #[test]
    fn desktop_profile_is_managed_by_the_electron_application() {
        let (invocation, _, err) = parse_rendered(&["--profile", "desktop"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: profile \"desktop\" is managed exclusively by the Electron application\n"
        );
    }

    #[test]
    fn the_first_unknown_token_starts_the_app_arguments() {
        let (invocation, out, err) = parse_rendered(&["--profile", "headless", "--help"]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "headless".to_owned(),
                patches: Vec::new(),
                args: vec!["--help".to_owned()],
            })
        );
        assert_eq!(out, "");
        assert_eq!(err, "");

        let (invocation, _, _) = parse_rendered(&["--profile", "headless", "--does-not-exist"]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "headless".to_owned(),
                patches: Vec::new(),
                args: vec!["--does-not-exist".to_owned()],
            })
        );
    }

    #[test]
    fn a_bare_name_abbreviates_the_profile_flag() {
        let (invocation, _, _) = parse_rendered(&["headless", "say hi"]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "headless".to_owned(),
                patches: Vec::new(),
                args: vec!["say hi".to_owned()],
            })
        );
    }

    #[test]
    fn double_dash_ends_launcher_option_parsing() {
        let (invocation, _, _) = parse_rendered(&["--profile", "headless", "--", "--json"]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "headless".to_owned(),
                patches: Vec::new(),
                args: vec!["--json".to_owned()],
            })
        );
    }

    #[test]
    fn patches_are_collected_in_order() {
        let (invocation, _, _) = parse_rendered(&[
            "--profile",
            "headless",
            "--patch",
            "a.yml",
            "--patch",
            "b.yml",
        ]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "headless".to_owned(),
                patches: vec!["a.yml".to_owned(), "b.yml".to_owned()],
                args: Vec::new(),
            })
        );
    }

    #[test]
    fn empty_patch_is_rejected() {
        let (invocation, _, err) = parse_rendered(&["--profile", "headless", "--patch", ""]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(err, "error: --patch needs a path\n");
    }

    #[test]
    fn a_missing_option_value_is_a_usage_error() {
        let (invocation, _, err) = parse_rendered(&["--profile"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(err, "error: option '--profile <name>' argument missing\n");
    }

    #[test]
    fn a_profile_may_be_selected_only_once() {
        let (invocation, _, err) = parse_rendered(&["--profile", "a", "--profile", "b"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: option '--profile <name>' argument 'b' is invalid. \
             select a profile only once\n"
        );
    }

    #[test]
    fn plugin_requires_a_profile() {
        let (invocation, _, err) = parse_rendered(&["plugin"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: required option '--profile <name>' not specified\n"
        );
    }

    #[test]
    fn plugin_requires_arguments_to_forward() {
        let (invocation, _, err) = parse_rendered(&["plugin", "--profile", "headless"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: plugin needs pnpm arguments to forward (e.g. add <package>)\n"
        );
    }

    #[test]
    fn plugin_help_is_printed_by_the_subcommand() {
        let (invocation, out, _) = parse_rendered(&["plugin", "--help"]);
        assert_eq!(invocation, Invocation::Exit { code: 0 });
        assert_eq!(out, PLUGIN_HELP);
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn a_missing_profile_reports_the_oracle_diagnostic() {
        let error = resolve_profile("héllo wörld").expect_err("missing");
        assert_eq!(
            error.message(),
            "dsh: profile \"héllo wörld\" does not exist; \
             create it with 'dsh plugin --profile héllo wörld add <package>'"
        );
    }

    #[test]
    fn the_rendered_profile_error_matches_the_recorded_bytes() {
        let error = resolve_profile("日本語").expect_err("missing");
        assert_eq!(
            format!("Error: {}\n", error.message()),
            "Error: dsh: profile \"日本語\" does not exist; \
             create it with 'dsh plugin --profile 日本語 add <package>'\n"
        );
    }

    #[test]
    fn custom_profiles_route_by_their_bundle_app() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("profiles/custom");
        std::fs::create_dir_all(&dir).expect("profile");
        for (bundles, expected) in [
            (
                serde_json::json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"]),
                ProfileResolution::Supported(BootableProfile::Web),
            ),
            (
                serde_json::json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-headless"]),
                ProfileResolution::Supported(BootableProfile::Headless),
            ),
            (
                serde_json::json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-sdk-app"]),
                ProfileResolution::Supported(BootableProfile::Sdk),
            ),
            (
                serde_json::json!(["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-sdk-minimal"]),
                ProfileResolution::Supported(BootableProfile::SdkMinimal),
            ),
            (
                serde_json::json!(["@deepseek-ai/dsh-base", "my-tui-app"]),
                ProfileResolution::Supported(BootableProfile::Tui),
            ),
            (
                serde_json::json!(["@deepseek-ai/dsh-base"]),
                ProfileResolution::Unsupported(UnsupportedProfile {
                    profile: "custom".to_owned(),
                }),
            ),
        ] {
            std::fs::write(
                dir.join("package.json"),
                serde_json::json!({"dsh": {"profile": {"bundles": bundles}}}).to_string(),
            )
            .expect("manifest");
            assert_eq!(custom_profile_resolution(&dir, "custom"), expected);
        }
    }

    #[test]
    fn shipped_profiles_resolve_without_a_home_directory() {
        assert_eq!(
            resolve_profile("headless").expect("headless"),
            ProfileResolution::Supported(BootableProfile::Headless)
        );
        assert_eq!(
            resolve_profile("sdk").expect("sdk"),
            ProfileResolution::Supported(BootableProfile::Sdk)
        );
        assert_eq!(
            resolve_profile("sdk-minimal").expect("sdk-minimal"),
            ProfileResolution::Supported(BootableProfile::SdkMinimal)
        );
        assert_eq!(
            resolve_profile("web").expect("web"),
            ProfileResolution::Supported(BootableProfile::Web)
        );
    }

    #[test]
    fn dump_config_selections_parse() {
        let (invocation, _, _) = parse_rendered(&["--profile", "headless", "--dump-config"]);
        assert_eq!(
            invocation,
            Invocation::DumpConfig(DumpConfigInvocation {
                profile: "headless".to_owned(),
                default_only: false,
                patches: Vec::new(),
            })
        );

        let (invocation, _, _) = parse_rendered(&[
            "--profile",
            "headless",
            "--dump-config",
            "--patch",
            "one.yml",
            "--patch",
            "two.yml",
        ]);
        assert_eq!(
            invocation,
            Invocation::DumpConfig(DumpConfigInvocation {
                profile: "headless".to_owned(),
                default_only: false,
                patches: vec!["one.yml".to_owned(), "two.yml".to_owned()],
            })
        );

        let (invocation, _, _) =
            parse_rendered(&["--profile", "headless", "--dump-default-config"]);
        assert_eq!(
            invocation,
            Invocation::DumpConfig(DumpConfigInvocation {
                profile: "headless".to_owned(),
                default_only: true,
                patches: Vec::new(),
            })
        );

        let (invocation, _, _) = parse_rendered(&[
            "--profile",
            "headless",
            "--dump-config-schema",
            "--patch",
            "one.yml",
        ]);
        assert_eq!(
            invocation,
            Invocation::DumpConfigSchema(DumpConfigSchemaInvocation {
                profile: "headless".to_owned(),
                patches: vec!["one.yml".to_owned()],
            })
        );
    }

    #[test]
    fn dump_config_rejects_ambiguous_combinations() {
        let (invocation, _, err) = parse_rendered(&[
            "--profile",
            "headless",
            "--dump-config",
            "--dump-config-schema",
        ]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: --dump-config, --dump-default-config, and --dump-config-schema are mutually exclusive\n"
        );

        let (invocation, _, err) = parse_rendered(&[
            "--profile",
            "headless",
            "--dump-default-config",
            "--patch",
            "one.yml",
        ]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: --dump-default-config prints the bundle layers and takes no --patch\n"
        );

        let (invocation, _, err) =
            parse_rendered(&["--profile", "headless", "--dump-config", "task"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: config dumps take no app arguments, got \"task\"\n"
        );
    }

    #[test]
    fn profile_equals_syntax_and_setup_parse() {
        let (invocation, _, _) = parse_rendered(&["--profile=headless", "--help"]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "headless".to_owned(),
                patches: Vec::new(),
                args: vec!["--help".to_owned()],
            })
        );

        let (invocation, _, _) = parse_rendered(&["setup", "--local"]);
        assert_eq!(
            invocation,
            Invocation::Setup {
                args: vec!["--local".to_owned()],
            }
        );
        let (invocation, _, _) = parse_rendered(&["--setup"]);
        assert_eq!(invocation, Invocation::Setup { args: Vec::new() });
    }

    #[test]
    fn terminal_profile_aliases_are_bootable() {
        for name in ["tui", "cli"] {
            assert_eq!(
                resolve_profile(name).expect("terminal profile"),
                ProfileResolution::Supported(BootableProfile::Tui)
            );
        }
    }

    #[test]
    fn plugin_equals_syntax_and_passthrough_parse() {
        let (invocation, _, _) = parse_rendered(&["plugin", "--profile=web", "add", "left-pad"]);
        assert_eq!(
            invocation,
            Invocation::Plugin(PluginInvocation {
                profile: "web".to_owned(),
                args: vec!["add".to_owned(), "left-pad".to_owned()],
            })
        );

        let (invocation, _, _) =
            parse_rendered(&["plugin", "--profile", "web", "--", "--filter", "x"]);
        assert_eq!(
            invocation,
            Invocation::Plugin(PluginInvocation {
                profile: "web".to_owned(),
                args: vec!["--filter".to_owned(), "x".to_owned()],
            })
        );
    }

    #[test]
    fn plugin_rejects_empty_and_desktop_profiles() {
        let (invocation, _, err) = parse_rendered(&["plugin", "--profile", "", "add", "x"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(err, "error: --profile needs a name\n");

        let (invocation, _, err) = parse_rendered(&["plugin", "--profile", "desktop", "add", "x"]);
        assert_eq!(invocation, Invocation::Exit { code: 1 });
        assert_eq!(
            err,
            "error: profile \"desktop\" is managed exclusively by the Electron application\n"
        );
    }

    #[test]
    fn from_default_profile_parses() {
        let (invocation, _, _) =
            parse_rendered(&["--profile", "custom", "--from-default-profile", "web"]);
        assert_eq!(
            invocation,
            Invocation::Profile(ProfileInvocation {
                profile: "custom".to_owned(),
                patches: Vec::new(),
                args: Vec::new(),
            })
        );
    }

    #[test]
    fn every_help_text_ends_with_exactly_one_blank_line() {
        for text in [
            LAUNCHER_HELP,
            HEADLESS_HELP,
            SDK_HELP,
            SDK_MINIMAL_HELP,
            TUI_HELP,
            SETUP_HELP,
        ] {
            assert!(
                text.ends_with("\n\n"),
                "help text lacks a trailing blank line"
            );
        }
    }
}
