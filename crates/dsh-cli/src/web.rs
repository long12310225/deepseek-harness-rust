//! `dsh web`: start the product web host and open its launch URL.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::launcher::{ProfileInvocation, dsh_home};

/// Version the profile bootstrap and sidecar use.
const HARNESS_VERSION: &str = "0.2.3-alpha.3";

const WEB_HELP: &str = "Usage: dsh web [options]\n\nOptions:\n  --no-open             print the URL without opening a browser\n  --port <port>         bind port (0 chooses an ephemeral port)\n  --static-dir <dir>    serve a different built client\n  -h, --help            show this help\n";

#[derive(Default)]
struct WebOptions {
    no_open: bool,
    port: u16,
    static_dir: Option<PathBuf>,
}

fn parse(options: &[String]) -> Result<WebOptions, String> {
    let mut parsed = WebOptions::default();
    let mut index = 0;
    while index < options.len() {
        let argument = options[index].as_str();
        match argument {
            "--no-open" => {
                parsed.no_open = true;
                index += 1;
            }
            "--port" => {
                index += 1;
                parsed.port = options
                    .get(index)
                    .ok_or_else(|| "error: --port needs a number".to_owned())?
                    .parse()
                    .map_err(|_| "error: --port needs a number".to_owned())?;
                index += 1;
            }
            "--static-dir" => {
                index += 1;
                parsed.static_dir =
                    Some(PathBuf::from(options.get(index).ok_or_else(|| {
                        "error: --static-dir needs a path".to_owned()
                    })?));
                index += 1;
            }
            other => return Err(format!("error: unknown web option {other:?}")),
        }
    }
    Ok(parsed)
}

/// Run `dsh web`.
#[must_use]
pub fn run(invocation: &ProfileInvocation) -> i32 {
    if invocation
        .args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        print!("{WEB_HELP}");
        return 0;
    }
    let options = match parse(&invocation.args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let Some(home) = dsh_home() else {
        eprintln!("dsh: cannot resolve $DSH_HOME");
        return 1;
    };
    let node = std::env::var_os("DSH_NODE").map(PathBuf::from);
    let pnpm = std::env::var_os("DSH_PNPM").map(PathBuf::from);
    let profile = if invocation.profile == "web" {
        match dsh_host::profile::bootstrap_web_profile(
            &home,
            HARNESS_VERSION,
            pnpm.as_deref(),
            node.as_deref(),
            true,
        ) {
            Ok(profile) => profile.dir,
            Err(error) => {
                eprintln!("dsh: web profile: {error}");
                return 1;
            }
        }
    } else {
        let dir = home.join("profiles").join(&invocation.profile);
        if !dir.join("package.json").is_file() {
            eprintln!("dsh: profile {} does not exist", invocation.profile);
            return 1;
        }
        dir
    };
    let Some(entry) = sidecar_entry(&profile) else {
        eprintln!("dsh: cannot find the plugin host; set DSH_SIDECAR_ENTRY or DSH_SIDECAR_DIST");
        return 1;
    };
    let Some(bin) = web_host_bin() else {
        eprintln!("dsh: cannot find dsh-web-host; run `cargo build -p dsh-web-host`");
        return 1;
    };
    let static_dir = options.static_dir.unwrap_or_else(|| {
        std::env::var_os("DSH_STATIC_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/dsh-frontend/dist")
            })
    });
    if !static_dir.join("index.html").is_file() {
        eprintln!("dsh: vendored frontend missing at {}", static_dir.display());
        return 1;
    }
    let mut command = Command::new(bin);
    command
        .arg("--home")
        .arg(&home)
        .arg("--sessions-dir")
        .arg(home.join("sessions"))
        .arg("--static-dir")
        .arg(&static_dir)
        .arg("--port")
        .arg(options.port.to_string())
        .arg("--token")
        .arg(uuid::Uuid::new_v4().simple().to_string())
        .env("DSH_SIDECAR_ENTRY", &entry)
        .env("DSH_PROFILE_DIR", &profile)
        .env("DSH_HARNESS_VERSION", HARNESS_VERSION)
        .env("DSH_SIDECAR_WATCH", "1")
        .stdout(Stdio::piped());
    if let Some(node) = &node {
        command.env("DSH_NODE", node);
    }
    if let Some(base_url) = std::env::var_os("DEEPSEEK_BASE_URL") {
        command.arg("--llm-base-url").arg(base_url);
    }
    if let Some(key) = std::env::var_os("DEEPSEEK_API_KEY") {
        command.arg("--api-key").arg(key);
    }
    if let Some(provider) = std::env::var_os("DEEPSEEK_PROVIDER") {
        command.arg("--provider").arg(provider);
    }
    if let Some(model) = std::env::var_os("DEEPSEEK_MODEL") {
        command.arg("--model").arg(model);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("dsh: cannot start dsh-web-host: {error}");
            return 1;
        }
    };
    let Some(stdout) = child.stdout.take() else {
        eprintln!("dsh: dsh-web-host has no stdout");
        let _ = child.kill();
        return 1;
    };
    let mut line = String::new();
    if BufReader::new(stdout).read_line(&mut line).is_err() {
        eprintln!("dsh: cannot read the web host URL");
        let _ = child.kill();
        return 1;
    }
    let url = serde_json::from_str::<serde_json::Value>(&line)
        .ok()
        .and_then(|value| {
            value
                .get("entryUrl")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    let Some(url) = url else {
        eprintln!(
            "dsh: dsh-web-host did not report an entry URL: {}",
            line.trim()
        );
        let _ = child.kill();
        return 1;
    };
    println!("DeepSeek Harness web: {url}");
    if !options.no_open {
        open_browser(&url);
    }
    child.wait().map_or(1, |status| status.code().unwrap_or(1))
}

fn sidecar_entry(profile: &Path) -> Option<PathBuf> {
    if let Some(entry) = std::env::var_os("DSH_SIDECAR_ENTRY").filter(|entry| !entry.is_empty()) {
        let path = PathBuf::from(entry);
        if path.is_file() {
            return Some(path);
        }
    }
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sidecar/plugin-host/dist/index.js");
    if source.is_file() {
        return Some(source);
    }
    let dist = std::env::var_os("DSH_SIDECAR_DIST").map(PathBuf::from)?;
    let target = profile.join(".dsh-sidecar");
    let _ = std::fs::remove_dir_all(&target);
    copy_dir(&dist, &target).ok()?;
    let entry = target.join("index.js");
    entry.is_file().then_some(entry)
}

fn copy_dir(source: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let destination = target.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &destination)?;
        } else {
            std::fs::copy(&path, &destination)?;
        }
    }
    Ok(())
}

fn web_host_bin() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("DSH_WEB_HOST_BIN").filter(|bin| !bin.is_empty()) {
        let path = PathBuf::from(bin);
        if path.is_file() {
            return Some(path);
        }
    }
    let current = std::env::current_exe().ok()?;
    let sibling = current.with_file_name(if cfg!(windows) {
        "dsh-web-host.exe"
    } else {
        "dsh-web-host"
    });
    if sibling.is_file() {
        return Some(sibling);
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/dsh-web-host");
    source.is_file().then_some(source)
}

fn open_browser(url: &str) {
    let command = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "cmd"
    } else {
        "xdg-open"
    };
    let mut command = Command::new(command);
    if cfg!(windows) {
        command.args(["/C", "start", "", url]);
    } else {
        command.arg(url);
    }
    let _ = command.spawn();
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn web_options_parse() {
        let options = parse(&[
            "--no-open".to_owned(),
            "--port".to_owned(),
            "9000".to_owned(),
        ])
        .expect("options");
        assert!(options.no_open);
        assert_eq!(options.port, 9000);
    }

    #[test]
    fn unknown_web_options_are_refused() {
        assert!(parse(&["--wat".to_owned()]).is_err());
    }
}
