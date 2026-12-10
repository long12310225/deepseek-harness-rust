//! Command-line flags the suite uses to shape one host fixture.

use std::path::{Path, PathBuf};

use dsh_web::WebAuth;

/// Fixed launch token the suite may pin; the default is fresh per run.
const DEFAULT_TOKEN: &str = "dsh-e2e-launch-token";

/// One parsed invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Args {
    /// Built client directory served by the host.
    pub static_dir: PathBuf,
    /// Directory holding the Session logs.
    pub sessions_dir: PathBuf,
    /// Account home the settings document and credential store live under.
    pub home: PathBuf,
    /// Loopback port; `0` asks the OS for one.
    pub port: u16,
    /// Launch token, or `None` for a host that requires no credential.
    pub token: Option<String>,
    /// Messages endpoint the turn runner posts to; `None` disables turns.
    pub llm_base_url: Option<String>,
    /// API key the turn runner sends.
    pub api_key: String,
    /// Provider identity recorded on the turn.
    pub provider: String,
    /// Model identity recorded on the turn.
    pub model: String,
    /// Session created before the first request, when set.
    pub seed_session: Option<String>,
    /// Whether the host publishes the sidecar's client-module boot rows.
    pub client_modules: bool,
    /// Serve the deterministic market fixture index instead of HTTP.
    pub market_fixture: bool,
    /// Serve a loopback fixture npm registry and market index for install tests.
    pub fixture_registry: bool,
    /// Serve only the fixture registry and wait (for desktop UI tests).
    pub registry_only: bool,
}

impl Args {
    /// Parse the flags this launcher accepts.
    ///
    /// # Errors
    ///
    /// Returns the diagnostic for an unknown flag, a missing value, or a
    /// malformed port.
    pub fn parse(argv: &[String]) -> Result<Self, String> {
        let mut args = Self {
            static_dir: PathBuf::from("vendor/dsh-frontend/dist"),
            sessions_dir: PathBuf::from("target/e2e/sessions"),
            home: PathBuf::from("target/e2e/home"),
            port: 0,
            token: Some(DEFAULT_TOKEN.to_owned()),
            llm_base_url: None,
            api_key: "mock-key".to_owned(),
            provider: "deepseek".to_owned(),
            model: "mock-model".to_owned(),
            seed_session: None,
            client_modules: true,
            market_fixture: false,
            fixture_registry: false,
            registry_only: false,
        };
        let mut index = 0;
        while index < argv.len() {
            let flag = argv[index].as_str();
            let value = || {
                argv.get(index + 1)
                    .cloned()
                    .ok_or_else(|| format!("{flag} needs a value"))
            };
            match flag {
                "--static-dir" => {
                    args.static_dir = PathBuf::from(value()?);
                    index += 2;
                }
                "--sessions-dir" => {
                    args.sessions_dir = PathBuf::from(value()?);
                    index += 2;
                }
                "--home" => {
                    args.home = PathBuf::from(value()?);
                    index += 2;
                }
                "--port" => {
                    args.port = value()?
                        .parse()
                        .map_err(|_| format!("{flag} needs a port number"))?;
                    index += 2;
                }
                "--token" => {
                    args.token = Some(value()?);
                    index += 2;
                }
                "--anonymous" => {
                    args.token = None;
                    index += 1;
                }
                "--llm-base-url" => {
                    args.llm_base_url = Some(value()?);
                    index += 2;
                }
                "--api-key" => {
                    args.api_key = value()?;
                    index += 2;
                }
                "--provider" => {
                    args.provider = value()?;
                    index += 2;
                }
                "--model" => {
                    args.model = value()?;
                    index += 2;
                }
                "--seed-session" => {
                    args.seed_session = Some(value()?);
                    index += 2;
                }
                "--no-client-modules" => {
                    args.client_modules = false;
                    index += 1;
                }
                "--market-fixture" => {
                    args.market_fixture = true;
                    index += 1;
                }
                "--fixture-registry" => {
                    args.fixture_registry = true;
                    index += 1;
                }
                "--registry-only" => {
                    args.registry_only = true;
                    index += 1;
                }
                other => return Err(format!("unknown argument {other}")),
            }
        }
        Ok(args)
    }

    /// Authentication policy the server enforces.
    #[must_use]
    pub fn auth(&self) -> WebAuth {
        match &self.token {
            Some(token) => WebAuth::LaunchToken(token.clone()),
            None => WebAuth::Anonymous,
        }
    }

    /// Whether a prompt runs a real turn.
    #[must_use]
    pub fn turns_enabled(&self) -> bool {
        self.llm_base_url.is_some()
    }

    /// Create the directories this invocation serves from.
    ///
    /// # Errors
    ///
    /// Returns the I/O diagnostic for a directory that cannot be created.
    pub fn prepare(&self) -> Result<(), String> {
        for dir in [&self.sessions_dir, &self.home] {
            std::fs::create_dir_all(dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        }
        Ok(())
    }

    /// Home directory as the settings document sees it.
    #[must_use]
    pub fn home_dir(&self) -> &Path {
        &self.home
    }
}
