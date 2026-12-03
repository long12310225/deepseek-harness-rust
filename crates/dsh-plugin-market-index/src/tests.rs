use super::*;
use serde_json::{Value, json};

const INDEX_URL: &str = "https://market.example/dsh/index.json";
const COMMIT: &str = "3f9c2e1d8a4b6c0e7f1a2b3c4d5e6f708192a3b4";

fn with(mut base: Value, overrides: Value) -> Value {
    if let (Some(base), Some(overrides)) = (base.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

fn npm_version(overrides: Value) -> Value {
    with(
        json!({"version": "1.2.3", "publishTimestamp": 1790476800, "source": {"type": "npm"}}),
        overrides,
    )
}

fn entry(overrides: Value) -> Value {
    with(
        json!({"name": "@scope/dsh-foo", "versions": [npm_version(json!({}))]}),
        overrides,
    )
}

fn document(overrides: Value) -> Value {
    with(
        json!({
            "format": 1,
            "title": {"en": "Example Market", "zh": "示例市场"},
            "metadata": {
                "categories": {"productivity": {"title": "Productivity"}},
                "labels": {"official": {"title": {"en": "Official", "zh": "官方"}}, "ui": {"title": "UI"}},
                "sortKeys": {"downloads": {"title": "Downloads", "order": "desc"}}
            },
            "plugins": [entry(json!({}))],
        }),
        overrides,
    )
}

fn rejection(value: &Value) -> MarketIndexError {
    parse_market_index(value, INDEX_URL).expect_err("rejected")
}

fn entry_rejection(overrides: Value) -> String {
    rejection(&document(json!({"plugins": [entry(overrides)]}))).to_string()
}

fn version_rejection(overrides: Value) -> String {
    entry_rejection(json!({"versions": [npm_version(overrides)]}))
}

#[test]
fn accepts_a_complete_index_resolves_icons_orders_versions_and_drops_unknown_members() {
    let document = document(json!({
        "description": "Community bundles",
        "extra": true,
        "plugins": [
            entry(json!({
                "title": {"en": "Foo", "zh-cn": "甲"},
                "description": "Does foo",
                "icon": "icons/foo.svg",
                "author": "Jane Doe",
                "homepage": "https://github.com/jane/dsh-foo#readme",
                "repository": {"url": "https://github.com/jane/dsh-plugins", "directory": "packages/foo", "type": "git"},
                "metadata": {"category": "productivity", "keywords": ["review"], "labels": ["official", "ui"], "sortKeys": {"downloads": 12}, "extra": 1},
                "unknown": "ignored",
                "versions": [
                    npm_version(json!({"version": "1.2.3-rc.1", "publishTimestamp": 1})),
                    npm_version(json!({"source": {"type": "npm", "registry": "https://registry.example/", "note": "x"}, "engines": {"dsh": ">=0.2.0", "node": ">=22"}})),
                    npm_version(json!({"version": "1.10.0", "publishTimestamp": 2, "engines": {}})),
                ],
            })),
            json!({
                "name": "dsh-bar",
                "icon": "data:image/png;base64,iVBORw==",
                "versions": [{
                    "version": "1.0.0-rc.1+build.5", "publishTimestamp": 0,
                    "source": {"type": "git", "url": "https://gitlab.example/group/sub/repo", "commit": COMMIT, "path": "packages/bar"},
                }],
            }),
        ],
    }));
    let index = parse_market_index(&document, INDEX_URL).expect("index");
    let expected = json!({
        "format": 1,
        "title": {"en": "Example Market", "zh": "示例市场"},
        "description": "Community bundles",
        "metadata": {
            "categories": {"productivity": {"title": "Productivity"}},
            "labels": {"official": {"title": {"en": "Official", "zh": "官方"}}, "ui": {"title": "UI"}},
            "sortKeys": {"downloads": {"title": "Downloads", "order": "desc"}},
        },
        "plugins": [
            {
                "name": "@scope/dsh-foo",
                "title": {"en": "Foo", "zh-cn": "甲"},
                "description": "Does foo",
                "icon": "https://market.example/dsh/icons/foo.svg",
                "author": "Jane Doe",
                "homepage": "https://github.com/jane/dsh-foo#readme",
                "repository": {"url": "https://github.com/jane/dsh-plugins", "directory": "packages/foo"},
                "metadata": {"category": "productivity", "keywords": ["review"], "labels": ["official", "ui"], "sortKeys": {"downloads": 12.0}},
                "versions": [
                    {"version": "1.10.0", "publishTimestamp": 2, "source": {"type": "npm"}, "engines": {}},
                    {"version": "1.2.3", "publishTimestamp": 1790476800, "source": {"type": "npm", "registry": "https://registry.example/"}, "engines": {"dsh": ">=0.2.0"}},
                    {"version": "1.2.3-rc.1", "publishTimestamp": 1, "source": {"type": "npm"}, "engines": {}},
                ],
            },
            {
                "name": "dsh-bar",
                "icon": "data:image/png;base64,iVBORw==",
                "metadata": {"keywords": [], "labels": [], "sortKeys": {}},
                "versions": [{
                    "version": "1.0.0-rc.1+build.5", "publishTimestamp": 0,
                    "source": {"type": "git", "url": "https://gitlab.example/group/sub/repo", "commit": COMMIT, "path": "packages/bar"},
                    "engines": {},
                }],
            },
        ],
    });
    assert_eq!(serde_json::to_value(&index).expect("serialize"), expected);
}

#[test]
fn accepts_an_index_without_metadata_or_plugins() {
    let index = parse_market_index(
        &json!({"format": 1, "title": "Empty", "plugins": []}),
        INDEX_URL,
    )
    .expect("index");
    assert_eq!(
        serde_json::to_value(&index).expect("serialize"),
        json!({
            "format": 1,
            "title": "Empty",
            "metadata": {"categories": {}, "labels": {}, "sortKeys": {}},
            "plugins": [],
        })
    );
}

#[test]
fn normalizes_absent_and_null_metadata_without_inventing_zero() {
    for metadata in [
        None,
        Some(Value::Null),
        Some(json!({})),
        Some(json!({"category": null, "keywords": null, "labels": null, "sortKeys": null})),
        Some(json!({"sortKeys": {"downloads": null}})),
    ] {
        let plugin = match metadata {
            None => entry(json!({})),
            Some(metadata) => entry(json!({"metadata": metadata})),
        };
        let index =
            parse_market_index(&document(json!({"plugins": [plugin]})), INDEX_URL).expect("index");
        let metadata = &index.plugins[0].metadata;
        assert!(metadata.category.is_none());
        assert!(metadata.keywords.is_empty());
        assert!(metadata.labels.is_empty());
        assert!(metadata.sort_keys.is_empty());
    }
    let index = parse_market_index(
        &document(json!({"plugins": [entry(json!({"metadata": {"sortKeys": {"downloads": 0}}}))]})),
        INDEX_URL,
    )
    .expect("index");
    assert_eq!(
        index.plugins[0].metadata.sort_keys.get("downloads"),
        Some(&0.0)
    );
    assert!(
        entry_rejection(json!({"metadata": {"sortKeys": {"downloads": "n/a"}}}))
            .contains("must be a finite number")
    );
}

#[test]
fn preserves_free_form_keywords_including_order_duplicates_and_empty_strings() {
    for keywords in [
        json!([]),
        json!(["market-specific", " npm ", "中文", "", "market-specific"]),
    ] {
        let index = parse_market_index(
            &json!({"format": 1, "title": "Keywords", "plugins": [entry(json!({"metadata": {"keywords": keywords.clone()}}))]}),
            INDEX_URL,
        )
        .expect("index");
        assert_eq!(
            serde_json::to_value(&index.plugins[0].metadata.keywords).expect("json"),
            keywords
        );
    }
    for keywords in [json!("review"), json!({})] {
        assert_eq!(
            entry_rejection(json!({"metadata": {"keywords": keywords}})),
            "$.plugins[0].metadata.keywords must be an array"
        );
    }
    assert_eq!(
        entry_rejection(json!({"metadata": {"keywords": ["review", 1]}})),
        "$.plugins[0].metadata.keywords[1] must be a string"
    );
}

#[test]
fn rejects_root_violations_with_their_json_path() {
    assert_eq!(rejection(&json!([])).to_string(), "$ must be an object");
    assert_eq!(rejection(&document(json!({"format": 2}))).path, "$.format");
    assert_eq!(
        rejection(&document(json!({"title": "  "}))).to_string(),
        "$.title must be a string with a non-whitespace character"
    );
    assert_eq!(
        rejection(&document(json!({"title": {"zh": "市场"}}))).to_string(),
        "$.title must contain en"
    );
    assert_eq!(
        rejection(&document(json!({"title": {"EN": "Market"}}))).to_string(),
        "$.title.EN must be keyed by a lowercase language id"
    );
    assert_eq!(
        rejection(&document(json!({"plugins": {}}))).to_string(),
        "$.plugins must be an array"
    );
    assert_eq!(
        rejection(&document(json!({"metadata": []}))).to_string(),
        "$.metadata must be an object"
    );
    assert_eq!(
        rejection(&document(
            json!({"metadata": {"labels": {"": {"title": "x"}}}})
        ))
        .to_string(),
        "$.metadata.labels must not declare an empty id"
    );
    assert_eq!(
        rejection(&document(json!({"metadata": {"categories": {"a": "x"}}}))).to_string(),
        "$.metadata.categories.a must be an object"
    );
    assert_eq!(
        rejection(&document(
            json!({"metadata": {"sortKeys": {"a": {"title": "A", "order": "up"}}}})
        ))
        .to_string(),
        "$.metadata.sortKeys.a.order must be \"asc\" or \"desc\""
    );
}

#[test]
fn rejects_plugin_identity_author_and_version_list_violations() {
    assert_eq!(
        entry_rejection(json!({"name": "Bad Name"})),
        "$.plugins[0].name must be a valid npm package name"
    );
    assert_eq!(
        entry_rejection(json!({"name": format!("a{}", "b".repeat(214))})),
        "$.plugins[0].name must be a valid npm package name"
    );
    assert_eq!(
        entry_rejection(json!({"author": " "})),
        "$.plugins[0].author must be a string with a non-whitespace character"
    );
    assert_eq!(
        entry_rejection(json!({"homepage": "javascript:alert(1)"})),
        "$.plugins[0].homepage must use https: or http:"
    );
    assert_eq!(
        entry_rejection(json!({"homepage": "docs/foo"})),
        "$.plugins[0].homepage must be an absolute URL"
    );
    assert_eq!(
        entry_rejection(json!({"homepage": 3})),
        "$.plugins[0].homepage must be a string with a non-whitespace character"
    );
    assert_eq!(
        entry_rejection(json!({"repository": "https://github.com/o/r"})),
        "$.plugins[0].repository must be an object"
    );
    assert_eq!(
        entry_rejection(json!({"repository": {"url": "git+ssh://git@github.com/o/r.git"}})),
        "$.plugins[0].repository.url must use https: or http:"
    );
    assert_eq!(
        entry_rejection(json!({"repository": {"url": "https://github.com/o/r#main"}})),
        "$.plugins[0].repository.url must not contain a query or fragment"
    );
    assert_eq!(
        entry_rejection(
            json!({"repository": {"url": "https://github.com/o/r", "directory": "../x"}})
        ),
        "$.plugins[0].repository.directory must be a relative directory of letters, digits, and ._@+- segments without . or .."
    );
    assert_eq!(
        entry_rejection(json!({"versions": []})),
        "$.plugins[0].versions must be a non-empty array"
    );
    assert_eq!(
        entry_rejection(json!({"versions": npm_version(json!({}))})),
        "$.plugins[0].versions must be a non-empty array"
    );
    assert_eq!(
        entry_rejection(
            json!({"versions": [npm_version(json!({})), npm_version(json!({"publishTimestamp": 5}))]})
        ),
        "$.plugins[0].versions[1].version duplicates 1.2.3"
    );
    assert_eq!(
        rejection(&document(
            json!({"plugins": [entry(json!({})), entry(json!({}))]})
        ))
        .to_string(),
        "$.plugins[1].name duplicates @scope/dsh-foo"
    );
}

#[test]
fn rejects_version_identity_time_and_engine_violations() {
    assert_eq!(
        entry_rejection(json!({"versions": ["1.2.3"]})),
        "$.plugins[0].versions[0] must be an object"
    );
    assert_eq!(
        version_rejection(json!({"version": "v1.2.3"})),
        "$.plugins[0].versions[0].version must be an exact SemVer version"
    );
    assert_eq!(
        version_rejection(json!({"version": "^1.2.3"})),
        "$.plugins[0].versions[0].version must be an exact SemVer version"
    );
    for publish_timestamp in [json!("1"), json!(1.5), json!(-1), json!(100000000000_i64)] {
        assert_eq!(
            version_rejection(json!({"publishTimestamp": publish_timestamp})),
            "$.plugins[0].versions[0].publishTimestamp must be an integer number of Unix seconds in [0, 10^11)"
        );
    }
    assert_eq!(
        version_rejection(json!({"engines": ">=1"})),
        "$.plugins[0].versions[0].engines must be an object"
    );
    assert_eq!(
        version_rejection(json!({"engines": {"dsh": ""}})),
        "$.plugins[0].versions[0].engines.dsh must be a string with a non-whitespace character"
    );
    assert_eq!(
        version_rejection(json!({"engines": {"dsh": "workspace:*"}})),
        "$.plugins[0].versions[0].engines.dsh must not be a workspace: range"
    );
    assert_eq!(
        version_rejection(json!({"engines": {"dsh": "broken"}})),
        "$.plugins[0].versions[0].engines.dsh must be a SemVer range"
    );
    for range in [
        ">=0.2.0 <1.0.0",
        "1.2.3 - 2.0.0",
        ">=1 || <0.5",
        "^1.2",
        "~1.2.3",
    ] {
        assert!(
            parse_market_index(
                &document(json!({"plugins": [entry(json!({"versions": [npm_version(json!({"engines": {"dsh": range}}))]}))]})),
                INDEX_URL,
            )
            .is_ok(),
            "{range}"
        );
    }
}

#[test]
fn rejects_malformed_sources() {
    let at = "$.plugins[0].versions[0].source";
    assert_eq!(
        version_rejection(json!({"source": {"type": "tarball"}})),
        format!("{at}.type must be \"npm\" or \"git\"")
    );
    assert_eq!(
        version_rejection(json!({"source": {"type": "npm", "registry": "not a url"}})),
        format!("{at}.registry must be an absolute URL")
    );
    assert_eq!(
        version_rejection(
            json!({"source": {"type": "npm", "registry": "ftp://registry.example/"}})
        ),
        format!("{at}.registry must use https: or http:")
    );
    assert_eq!(
        version_rejection(
            json!({"source": {"type": "npm", "registry": "https://user:pw@registry.example/"}})
        ),
        format!("{at}.registry must not contain credentials")
    );
    assert_eq!(
        version_rejection(
            json!({"source": {"type": "npm", "registry": "https://registry.example/?a=1"}})
        ),
        format!("{at}.registry must not contain a query or fragment")
    );
    let git = |overrides: Value| {
        version_rejection(json!({"source": with(
            json!({"type": "git", "url": "https://github.com/o/r", "commit": COMMIT}),
            overrides,
        )}))
    };
    assert_eq!(
        git(json!({"commit": COMMIT.to_uppercase()})),
        format!("{at}.commit must be a lowercase 40-hex-digit commit SHA")
    );
    assert_eq!(
        git(json!({"commit": &COMMIT[..7]})),
        format!("{at}.commit must be a lowercase 40-hex-digit commit SHA")
    );
    assert_eq!(
        git(json!({"url": "http://github.com/o/r"})),
        format!("{at}.url must use https:")
    );
    assert_eq!(
        git(json!({"url": "https://GitHub.com/o/r"})),
        format!("{at}.url must be a canonical URL")
    );
    assert_eq!(
        git(json!({"url": "https://github.com/o/r#main"})),
        format!("{at}.url must not contain a query or fragment")
    );
    assert_eq!(
        git(json!({"url": "https://github.com/o"})),
        format!("{at}.url must name a repository with at least two path segments")
    );
    assert_eq!(
        git(json!({"url": "https://github.com/o/r/"})),
        format!("{at}.url must name a repository with at least two path segments")
    );
    assert_eq!(
        git(json!({"url": "https://example.com/o/r.tgz"})),
        format!("{at}.url must name a repository, not a tarball")
    );
    for path in ["../x", "a/./b", "a//b", "a&b", "a b"] {
        assert_eq!(
            git(json!({"path": path})),
            format!(
                "{at}.path must be a relative directory of letters, digits, and ._@+- segments without . or .."
            )
        );
    }
}

#[test]
fn rejects_malformed_icons_and_market_values() {
    let data_rule = "$.plugins[0].icon must be a base64 SVG, PNG, JPEG, or WebP data URL";
    for icon in [
        "data:image/gif;base64,R0lG",
        "data:image/png;base64,abc",
        "data:image/png;base64,",
    ] {
        assert_eq!(entry_rejection(json!({"icon": icon})), data_rule);
    }
    let largest = format!("data:image/png;base64,{}=", "A".repeat(43691));
    let index = parse_market_index(
        &document(json!({"plugins": [entry(json!({"icon": largest.clone()}))]})),
        INDEX_URL,
    )
    .expect("largest icon");
    assert_eq!(index.plugins[0].icon.as_deref(), Some(largest.as_str()));
    assert_eq!(
        entry_rejection(json!({"icon": format!("data:image/png;base64,{}", "A".repeat(43692))})),
        "$.plugins[0].icon must not exceed 32 KiB of decoded bytes"
    );
    assert_eq!(
        entry_rejection(json!({"icon": "http://cdn.example/a.png"})),
        "$.plugins[0].icon must resolve to https or the index origin"
    );
    assert_eq!(
        entry_rejection(json!({"icon": "javascript:alert(1)"})),
        "$.plugins[0].icon must resolve to https or the index origin"
    );
    assert_eq!(
        entry_rejection(json!({"icon": "https://["})),
        "$.plugins[0].icon must be a URL reference"
    );
    assert_eq!(
        entry_rejection(json!({"metadata": {"category": "missing"}})),
        "$.plugins[0].metadata.category references undeclared id \"missing\""
    );
    assert_eq!(
        entry_rejection(json!({"metadata": {"labels": "official"}})),
        "$.plugins[0].metadata.labels must be an array"
    );
    assert_eq!(
        entry_rejection(json!({"metadata": {"labels": ["official", "official"]}})),
        "$.plugins[0].metadata.labels must not repeat a label"
    );
    assert_eq!(
        entry_rejection(json!({"metadata": {"labels": ["constructor"]}})),
        "$.plugins[0].metadata.labels[0] references undeclared id \"constructor\""
    );
}

#[test]
fn accepts_absolute_and_origin_relative_icons_and_rejects_file_origins() {
    let local = "http://127.0.0.1:8080/index.json";
    let index = parse_market_index(
        &document(json!({"plugins": [
            entry(json!({"name": "a", "icon": "https://cdn.example/a.png"})),
            entry(json!({"name": "b", "icon": "/b.png"})),
            entry(json!({"name": "c", "icon": "data:image/svg+xml;base64,PHN2Zz4="})),
        ]})),
        local,
    )
    .expect("icons");
    assert_eq!(
        index
            .plugins
            .iter()
            .map(|plugin| plugin.icon.clone().expect("icon"))
            .collect::<Vec<_>>(),
        vec![
            "https://cdn.example/a.png".to_owned(),
            "http://127.0.0.1:8080/b.png".to_owned(),
            "data:image/svg+xml;base64,PHN2Zz4=".to_owned(),
        ]
    );
    let error = parse_market_index(
        &document(json!({"plugins": [entry(json!({"icon": "a.png"}))]})),
        "file:///srv/index.json",
    )
    .expect_err("file origin");
    assert_eq!(
        error.to_string(),
        "$.plugins[0].icon must resolve to https or the index origin"
    );
}

#[test]
fn keeps_underscore_and_proto_like_ids_as_ordinary_keys() {
    let raw = r#"{"format":1,"title":"T","metadata":{"labels":{"__proto__":{"title":"Proto"}},"sortKeys":{"__proto__":{"title":"P","order":"asc"}}},"plugins":[{"name":"a","versions":[{"version":"1.0.0","publishTimestamp":0,"source":{"type":"npm"}}],"metadata":{"labels":["__proto__"],"sortKeys":{"__proto__":3}}}]}"#;
    let value: Value = serde_json::from_str(raw).expect("json");
    let index = parse_market_index(&value, INDEX_URL).expect("index");
    assert_eq!(
        index.plugins[0].metadata.labels,
        vec!["__proto__".to_owned()]
    );
    assert_eq!(
        index.plugins[0].metadata.sort_keys.get("__proto__"),
        Some(&3.0)
    );
}

#[test]
fn refuses_a_relative_index_url() {
    assert!(parse_market_index(&json!({}), "index.json").is_err());
}

#[test]
fn builds_install_targets() {
    let npm = parse_market_index(
        &json!({"format": 1, "title": "T", "plugins": [entry(json!({"metadata": {"sortKeys": {}}}))]}),
        INDEX_URL,
    )
    .expect("index")
    .plugins
    .remove(0)
    .versions
    .remove(0);
    assert_eq!(
        market_install_target("dsh-foo", &npm),
        MarketInstallTarget {
            spec: "dsh-foo@1.2.3".to_owned(),
            registry: None,
        }
    );

    let git = parse_market_index(
        &document(json!({"plugins": [entry(json!({"versions": [npm_version(json!({"source": {"type": "git", "url": "https://gitlab.example/g/s/r.git", "commit": COMMIT, "path": "packages/a"}}))]}))]})),
        INDEX_URL,
    )
    .expect("index");
    assert_eq!(
        market_install_target("a", &git.plugins[0].versions[0]),
        MarketInstallTarget {
            spec: format!("git+https://gitlab.example/g/s/r.git#{COMMIT}&path:/packages/a"),
            registry: None,
        }
    );
}

#[test]
fn identifies_git_market_index_addresses() {
    for (address, git) in [
        (
            "https://raw.githubusercontent.com/team/plugins/main/index.json",
            false,
        ),
        ("https://cdn.example/plugins.json", false),
        ("https://github.com/team/plugins.json", true),
        ("https://git.example/team/plugins.git", true),
        ("ssh://git@git.example:2222/team/plugins.git", true),
        ("git@github.com:team/plugins.git", true),
        ("git+https://git.example/team/plugins", true),
        ("https://git.example/team/plugins", false),
        (
            "https://github.com/team/plugins/blob/main/index.json",
            false,
        ),
        ("file:///tmp/index.json", false),
        ("not an address", false),
    ] {
        assert_eq!(
            is_git_market_index_source_address(address),
            git,
            "{address}"
        );
    }
}

#[test]
fn canonicalizes_git_source_options_and_keeps_them_out_of_the_clone_url() {
    let source = git_market_index_source(
        "git@github.com:team/plugins",
        Some("market/index.json"),
        Some("release/stable"),
    )
    .expect("source");
    assert_eq!(
        parse_git_market_index_source(&source).expect("parse"),
        GitMarketIndexSource {
            url: "git+ssh://git@github.com/team/plugins.git?path=market%2Findex.json&ref=release%2Fstable".to_owned(),
            repository: "ssh://git@github.com/team/plugins.git".to_owned(),
            path: "market/index.json".to_owned(),
            git_ref: Some("release/stable".to_owned()),
        }
    );
    assert_eq!(
        git_market_index_source("https://github.com/team/plugins/", Some("index.json"), None)
            .expect("source"),
        "git+https://github.com/team/plugins.git"
    );
    let source = git_market_index_source(
        "https://github.com/team/plugins",
        None,
        Some("发布@staging"),
    )
    .expect("source");
    assert_eq!(
        parse_git_market_index_source(&source)
            .expect("parse")
            .git_ref
            .as_deref(),
        Some("发布@staging")
    );
    let source = git_market_index_source(
        "https://github.com/team/plugins",
        None,
        Some(&"A".repeat(40)),
    )
    .expect("source");
    assert_eq!(
        parse_git_market_index_source(&source)
            .expect("parse")
            .git_ref,
        Some("a".repeat(40))
    );
}

#[test]
fn rejects_unsupported_git_index_addresses() {
    for address in [
        "git+http://git.example/team/plugins",
        "git+https://user:token@git.example/team/plugins",
        "git+ssh://git:token@git.example/team/plugins",
        "git+https://github.com/team/plugins/blob/main/index.json",
        "git+https://git.example/team/plugins?token=secret",
        "git+https://git.example/team/plugins?path=..%2Findex.json",
        "git+https://git.example/team/plugins?ref=main%3Arefs%2Fheads%2Fother",
        "git+https://git.example/team/plugins?ref=main&ref=other",
        "git+https://git.example/team/plugins?ref=-main",
        "git+https://git.example/",
    ] {
        assert!(parse_git_market_index_source(address).is_err(), "{address}");
    }
}

#[test]
fn git_indexes_require_an_absolute_or_inline_icon() {
    let url =
        git_market_index_source("https://github.com/team/plugins", None, None).expect("source");
    let plugin = |icon: &str| {
        json!({"format": 1, "title": "Catalog", "plugins": [{
            "name": "plugin",
            "icon": icon,
            "versions": [{"version": "1.0.0", "publishTimestamp": 1, "source": {"type": "npm"}}],
        }]})
    };
    assert_eq!(
        parse_market_index(&plugin("https://cdn.example/icon.svg"), &url)
            .expect("index")
            .plugins[0]
            .icon
            .as_deref(),
        Some("https://cdn.example/icon.svg")
    );
    let error = parse_market_index(&plugin("icon.svg"), &url).expect_err("relative");
    assert_eq!(
        error.to_string(),
        "$.plugins[0].icon Git indexes require an absolute HTTPS or inline icon URL"
    );
}
