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
    assert_eq!(
        parse_install_spec("/plugins/dsh-x").expect("spec"),
        ParsedInstallSpec::Path {
            spec: "/plugins/dsh-x".to_owned(),
            path: "/plugins/dsh-x".to_owned(),
        }
    );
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
