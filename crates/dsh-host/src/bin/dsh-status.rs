//! `dsh-status`: print the desktop/web boot diagnostics as JSON.
//!
//! Usage: `dsh-status [--home <dir>] [--dist <dir>]`
//!        `dsh-status --ensure-web-profile [--install] [--version <v>]`
//!
//! The home defaults to `$DSH_HOME` (else `~/.dsh`) and the dist to
//! `vendor/dsh-frontend/dist`.

use std::path::{Path, PathBuf};

fn usage() -> String {
    "usage: dsh-status [--home <dir>] [--dist <dir>] [--ensure-web-profile [--install] [--version <v>]]"
        .to_owned()
}

#[derive(Debug, Default)]
struct Options {
    home: Option<PathBuf>,
    dist: Option<PathBuf>,
    ensure_web_profile: bool,
    install: bool,
    version: Option<String>,
}

fn parse(argv: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0;
    while index < argv.len() {
        match argv[index].as_str() {
            "--home" => {
                index += 1;
                options.home =
                    Some(PathBuf::from(argv.get(index).ok_or_else(|| {
                        format!("--home needs a value; {}", usage())
                    })?));
            }
            "--dist" => {
                index += 1;
                options.dist =
                    Some(PathBuf::from(argv.get(index).ok_or_else(|| {
                        format!("--dist needs a value; {}", usage())
                    })?));
            }
            "--ensure-web-profile" => options.ensure_web_profile = true,
            "--install" => options.install = true,
            "--version" => {
                index += 1;
                options.version = Some(
                    argv.get(index)
                        .ok_or_else(|| format!("--version needs a value; {}", usage()))?
                        .clone(),
                );
            }
            "--help" | "-h" => return Err(usage()),
            other => return Err(format!("unknown argument {other:?}; {}", usage())),
        }
        index += 1;
    }
    Ok(options)
}

fn print_json(value: serde_json::Value) {
    match serde_json::to_string_pretty(&value) {
        Ok(text) => println!("{text}"),
        Err(error) => {
            eprintln!("dsh-status: {error}");
            std::process::exit(1);
        }
    }
}

fn ensure_web_profile(home: &Path, version: &str, install: bool) -> Result<(), String> {
    let pnpm = std::env::var_os("DSH_PNPM")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from("pnpm")));
    let node_bin = std::env::var_os("DSH_SIDECAR_NODE")
        .map(PathBuf::from)
        .and_then(|node| node.parent().map(Path::to_path_buf));
    let profile = dsh_host::profile::bootstrap_web_profile(
        home,
        version,
        pnpm.as_deref(),
        node_bin.as_deref(),
        install,
    )?;
    print_json(serde_json::json!({
        "ok": true,
        "profile": profile.dir.to_string_lossy(),
        "installed": profile.installed,
        "install": install,
    }));
    Ok(())
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse(&argv) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let home = options
        .home
        .clone()
        .or_else(dsh_host::default_home)
        .unwrap_or_else(|| PathBuf::from(".dsh"));
    if options.ensure_web_profile {
        let version = options
            .version
            .as_deref()
            .unwrap_or(dsh_host::profile::PRODUCT_VERSION);
        if let Err(error) = ensure_web_profile(&home, version, options.install) {
            print_json(serde_json::json!({ "ok": false, "error": error }));
            std::process::exit(1);
        }
        return;
    }
    let dist = options
        .dist
        .or_else(|| Some(PathBuf::from("vendor/dsh-frontend/dist")))
        .unwrap_or_default();
    let report = dsh_host::status(&home, Some(&dist));
    print_json(report);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_diagnostics_and_bootstrap_options() {
        let options = parse(&[
            "--home".to_owned(),
            "/tmp/home".to_owned(),
            "--dist".to_owned(),
            "/tmp/dist".to_owned(),
        ])
        .expect("options");
        assert_eq!(options.home, Some(PathBuf::from("/tmp/home")));
        assert_eq!(options.dist, Some(PathBuf::from("/tmp/dist")));
        assert!(!options.ensure_web_profile);

        let ensure = parse(&[
            "--ensure-web-profile".to_owned(),
            "--install".to_owned(),
            "--version".to_owned(),
            "9.9.9".to_owned(),
        ])
        .expect("ensure");
        assert!(ensure.ensure_web_profile);
        assert!(ensure.install);
        assert_eq!(ensure.version.as_deref(), Some("9.9.9"));

        assert!(parse(&["--home".to_owned()]).is_err());
        assert!(parse(&["--bogus".to_owned()]).is_err());
    }
}
