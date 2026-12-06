use super::*;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn registry(spec: &str, name: &str, range: Option<&str>) -> ParsedInstallSpec {
    ParsedInstallSpec::Registry {
        spec: spec.to_owned(),
        name: name.to_owned(),
        range: range.map(str::to_owned),
    }
}

fn git(spec: &str, host: &str) -> ParsedInstallSpec {
    ParsedInstallSpec::Git {
        spec: spec.to_owned(),
        host: host.to_owned(),
    }
}

#[test]
fn reads_registry_names_with_an_optional_range() {
    assert_eq!(
        parse_install_spec(" dsh-better-sidebar ").expect("spec"),
        registry("dsh-better-sidebar", "dsh-better-sidebar", None)
    );
    assert_eq!(
        parse_install_spec("@acme/dsh-tool@^1.2").expect("spec"),
        registry("@acme/dsh-tool@^1.2", "@acme/dsh-tool", Some("^1.2"))
    );
    assert_eq!(
        parse_install_spec("pkg@latest").expect("spec"),
        registry("pkg@latest", "pkg", Some("latest"))
    );
}

#[test]
fn reads_absolute_paths_and_local_tarballs() {
    let absolute = if cfg!(windows) {
        r"C:\plugins\dsh-x"
    } else {
        "/plugins/dsh-x"
    };
    assert_eq!(
        parse_install_spec(absolute).expect("spec"),
        ParsedInstallSpec::Path {
            spec: absolute.to_owned(),
            path: absolute.to_owned(),
        }
    );
    #[cfg(unix)]
    {
        assert_eq!(
            parse_install_spec("file:/plugins/dsh-x").expect("spec"),
            ParsedInstallSpec::Path {
                spec: "file:/plugins/dsh-x".to_owned(),
                path: "/plugins/dsh-x".to_owned(),
            }
        );
        assert_eq!(
            parse_install_spec("link:/plugins/dsh-x").expect("spec"),
            ParsedInstallSpec::Path {
                spec: "link:/plugins/dsh-x".to_owned(),
                path: "/plugins/dsh-x".to_owned(),
            }
        );
        assert_eq!(
            parse_install_spec("/packs/dsh-x-1.0.0.tgz").expect("spec"),
            ParsedInstallSpec::Tarball {
                spec: "/packs/dsh-x-1.0.0.tgz".to_owned(),
                path: Some("/packs/dsh-x-1.0.0.tgz".to_owned()),
                host: None,
            }
        );
    }
}

#[test]
fn reads_git_hosts_and_tarball_urls() {
    for (spec, host) in [
        ("github:someone/dsh-plugin", "github.com"),
        ("gitlab:a/b#main", "gitlab.com"),
        ("bitbucket:a/b", "bitbucket.org"),
        ("gist:0123abcd", "gist.github.com"),
        ("git+ssh://git@github.com/a/b.git", "github.com"),
        ("git://host/a/b", "host"),
        ("git@github.com:a/b.git", "github.com"),
        ("https://github.com/a/b", "github.com"),
        ("https://github.com/a/b.git#v1", "github.com"),
        (
            "git+https://Git.Example.com:8443/a/b.git",
            "git.example.com:8443",
        ),
    ] {
        assert_eq!(
            parse_install_spec(spec).expect("spec"),
            git(spec, host),
            "{spec}"
        );
    }
    assert_eq!(
        parse_install_spec("https://cdn.example.com/x/y/z/dsh-x-1.0.0.tgz").expect("spec"),
        ParsedInstallSpec::Tarball {
            spec: "https://cdn.example.com/x/y/z/dsh-x-1.0.0.tgz".to_owned(),
            path: None,
            host: Some("cdn.example.com".to_owned()),
        }
    );
}

#[test]
fn refuses_what_neither_the_registry_nor_pnpm_would_take() {
    for (spec, reason) in [
        ("   ", "the package spec must not be empty"),
        ("./dsh-x", "a local path must be absolute"),
        ("../dsh-x", "a local path must be absolute"),
        ("file:./dsh-x", "a local path must be absolute"),
        (
            "https://example.com/not-a-package",
            "a URL must point at a git repository or a tarball",
        ),
        ("Dsh-Upper", "not a package name the registry accepts"),
        (".hidden", "not a package name the registry accepts"),
        ("has space", "not a package name the registry accepts"),
        ("pkg@", "a version after @ must not be empty"),
    ] {
        let error = parse_install_spec(spec).expect_err("refused");
        assert_eq!(error.spec, spec.trim());
        assert_eq!(error.reason, reason, "{spec}");
        assert_eq!(
            error.to_string(),
            format!("plugin-manager: {reason}: {}", spec.trim())
        );
    }
    let long = "a".repeat(215);
    assert_eq!(
        parse_install_spec(&long).expect_err("long").reason,
        "not a package name the registry accepts"
    );
}

#[test]
fn reads_the_origin_of_a_git_spec_pinned_to_a_full_commit() {
    for spec in [
        format!("git+https://GitLab.Example.com/g/plugins.git#{COMMIT}&path:/packages/a"),
        format!(
            "git+ssh://git@gitlab.example.com/g/plugins.git#path:/packages/a/&{}",
            COMMIT.to_uppercase()
        ),
        format!("git@gitlab.example.com:g/plugins.git/#{COMMIT}&path:packages/a"),
    ] {
        assert_eq!(
            pinned_git_origin(&spec).as_deref(),
            Some("gitlab.example.com/g/plugins#packages/a"),
            "{spec}"
        );
    }
    assert_eq!(
        pinned_git_origin(&format!("github:o/r#{COMMIT}&path:/p")),
        pinned_git_origin(&format!("git+https://github.com/o/r.git#{COMMIT}&path:/p"))
    );
    assert_eq!(
        pinned_git_origin(&format!("https://github.com/a/b#{COMMIT}")).as_deref(),
        Some("github.com/a/b#")
    );
    assert_eq!(
        pinned_git_origin(&format!("git+ssh://git@host:2222/a/b.git#{COMMIT}")).as_deref(),
        Some("host:2222/a/b#")
    );
}

#[test]
fn reads_nothing_from_a_spec_that_is_not_pinned_git() {
    for spec in [
        String::new(),
        "dsh-x@1.0.0".to_owned(),
        "/plugins/dsh-x".to_owned(),
        "git+https://host/a/b.git".to_owned(),
        "git+https://host/a/b.git#main&path:/a".to_owned(),
        format!("git+https://host/a/b.git#{}", &COMMIT[1..]),
        format!("git+https://host/a/b.git#{COMMIT}&path:/a&path:/b"),
        format!("git+https://host/a/b.git#{COMMIT}&{COMMIT}"),
    ] {
        assert_eq!(pinned_git_origin(&spec), None, "{spec}");
    }
}

#[test]
fn builds_the_spec_pnpm_adds_for_a_recorded_dependency() {
    let profile = std::path::Path::new("/profiles/p1");
    assert_eq!(
        dependency_spec("dsh-x", "^1.2", profile, None),
        "dsh-x@^1.2"
    );
    assert_eq!(
        dependency_spec("dsh-x", "latest", profile, Some("dsh-x")),
        "dsh-x@latest"
    );
    assert_eq!(
        dependency_spec("alias", "1.0.0", profile, Some("real-package")),
        "alias@alias@1.0.0"
    );
    assert_eq!(
        dependency_spec("dsh-x", "npm:other@1", profile, None),
        "dsh-x@npm:other@1"
    );
    assert_eq!(
        dependency_spec("dsh-x", "file:../dsh-x", profile, None),
        "file:/profiles/dsh-x"
    );
    assert_eq!(
        dependency_spec("dsh-x", "link:/plugins/dsh-x", profile, None),
        "link:/plugins/dsh-x"
    );
    assert_eq!(
        dependency_spec(
            "dsh-x",
            "https://user:token@example.test/x.git?ref=main",
            profile,
            None,
        ),
        "https://example.test/x.git?ref=main"
    );
    assert_eq!(
        dependency_spec("dsh-x", "git+ssh://git@github.test/a/b.git", profile, None),
        "git+ssh://git@github.test/a/b.git"
    );
    assert_eq!(
        dependency_spec("dsh-x", "git@github.test:a/b.git", profile, None),
        "git@github.test:a/b.git"
    );
    assert_eq!(
        dependency_spec("alias", "file:/plugins/x", profile, Some("real-package")),
        "alias@file:/plugins/x"
    );
}

#[test]
fn expands_a_home_relative_local_dependency() {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return;
    };
    let profile = std::path::Path::new("/profiles/p1");
    let expected = format!("link:{}/plugins", home.to_string_lossy().replace('\\', "/"));
    assert_eq!(
        dependency_spec("dsh-x", "link:~/plugins", profile, None),
        expected
    );
}

#[test]
fn names_the_end_of_a_failed_run_before_its_output() {
    let facts = InstallFailureFacts::new("ENOSPC").timed_out(true);
    assert_eq!(
        classify_install_failure(&facts),
        PluginInstallFailureKind::Timeout
    );
    let missing = InstallFailureFacts::new("").cause_code("ENOENT");
    assert_eq!(
        classify_install_failure(&missing),
        PluginInstallFailureKind::PnpmMissing
    );
    assert_eq!(
        classify_install_failure(&InstallFailureFacts::new("exited with 1")),
        PluginInstallFailureKind::Unknown
    );
}

#[test]
fn classifies_the_most_specific_install_failure_code() {
    let cases = [
        (
            "ERR_PNPM_IGNORED_BUILDS  Ignored build scripts: node-pty",
            PluginInstallFailureKind::BuildBlocked,
        ),
        (
            "[ERR_PNPM_GIT_DEP_PREPARE_NOT_ALLOWED] Failed to prepare git-hosted package",
            PluginInstallFailureKind::BuildBlocked,
        ),
        (
            "npm error code E404\nnpm error 404 Not Found - GET https://registry/x",
            PluginInstallFailureKind::NotFound,
        ),
        (
            "ERR_PNPM_NO_MATCHING_VERSION  No matching version found for x@9",
            PluginInstallFailureKind::NoMatchingVersion,
        ),
        (
            "npm error code ETARGET",
            PluginInstallFailureKind::NoMatchingVersion,
        ),
        (
            "ENOSPC: no space left on device, write",
            PluginInstallFailureKind::DiskFull,
        ),
        (
            "EACCES: permission denied, mkdir",
            PluginInstallFailureKind::Permission,
        ),
        (
            "ERR_PNPM_TARBALL_INTEGRITY  Got sha512-...",
            PluginInstallFailureKind::Integrity,
        ),
        (
            "ERR_PNPM_META_FETCH_FAIL  getaddrinfo ENOTFOUND registry",
            PluginInstallFailureKind::Network,
        ),
        ("ECONNRESET", PluginInstallFailureKind::Network),
        (
            "ERR_PNPM_FETCH_502  GET https://registry/x: Bad Gateway",
            PluginInstallFailureKind::Network,
        ),
        (
            "fatal: unable to access https://github.com/a/b/: Could not resolve host",
            PluginInstallFailureKind::Network,
        ),
        (
            "ERR_PNPM_NO_OFFLINE_META  Failed to resolve x@1 in package mirror",
            PluginInstallFailureKind::Unknown,
        ),
        (
            "npm error code FETCH_ERROR\nnpm error errno FETCH_ERROR",
            PluginInstallFailureKind::Network,
        ),
    ];
    for (log, kind) in cases {
        assert_eq!(
            classify_install_failure(&InstallFailureFacts::new(log)),
            kind,
            "{log}"
        );
    }
    for status in [401, 403, 404] {
        let log = format!(
            "fatal: unable to access 'https://github.com/acme/private.git/': The requested URL returned error: {status}"
        );
        assert_eq!(
            classify_install_failure(&InstallFailureFacts::new(&log)),
            PluginInstallFailureKind::Unknown,
            "{status}"
        );
    }
}
