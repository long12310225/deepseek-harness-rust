use super::*;
use dsh_plugin_market_index::parse_market_index;
use serde_json::{Value, json};

fn release(version: &str, overrides: Value) -> Value {
    let mut base = json!({
        "version": version,
        "publishTimestamp": 0,
        "source": {"type": "npm"},
    });
    if let (Some(base), Some(overrides)) = (base.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

fn entry(name: &str, overrides: Value, versions: Vec<Value>) -> Value {
    let mut base = json!({"name": name, "versions": versions});
    if let (Some(base), Some(overrides)) = (base.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

fn searchable() -> dsh_plugin_market_index::MarketIndex {
    let document = json!({
        "format": 1,
        "title": "Market",
        "metadata": {
            "categories": {
                "work": {"title": {"en": "Productivity", "zh": "效率"}},
                "fun": {"title": "Games"}
            },
            "labels": {
                "official": {"title": {"en": "Official", "zh": "官方"}},
                "ui": {"title": "UI"}
            },
            "sortKeys": {"downloads": {"title": "Downloads", "order": "desc"}}
        },
        "plugins": [
            entry(
                "dsh-weather",
                json!({
                    "description": {"en": "Shows the forecast without review", "ja": "天気予報を表示"},
                    "author": "Kim",
                    "metadata": {"category": "fun", "labels": ["ui"], "sortKeys": {"downloads": 10}}
                }),
                vec![release("1.0.0", json!({"publishTimestamp": 30}))],
            ),
            entry(
                "dsh-auto-review",
                json!({
                    "title": {"en": "Automatic review", "zh": "自动代码审查"},
                    "metadata": {"category": "work", "labels": ["official", "ui"], "keywords": ["lint"], "sortKeys": {"downloads": 50}}
                }),
                vec![
                    release("2.0.0", json!({"publishTimestamp": 10})),
                    release("1.0.0", json!({"publishTimestamp": 40})),
                ],
            ),
            entry(
                "dsh-notes",
                json!({
                    "description": "Keep a review checklist",
                    "metadata": {"category": "work", "labels": ["official"]}
                }),
                vec![release("1.0.0", json!({"publishTimestamp": 20}))],
            ),
        ],
    });
    parse_market_index(&document, "https://market.example/index.json").expect("index")
}

fn query(text: Option<&str>, sort: MarketSort) -> MarketQuery {
    MarketQuery {
        text: text.map(str::to_owned),
        category: None,
        labels: Vec::new(),
        sort,
        offset: 0,
        limit: 100,
    }
}

fn names(index: &dsh_plugin_market_index::MarketIndex, query: &MarketQuery) -> Vec<String> {
    MarketSearch::new(index)
        .select(query)
        .entries
        .iter()
        .map(|plugin| plugin.name.clone())
        .collect()
}

#[test]
fn preserves_publisher_order_through_category_and_label_filters() {
    let index = searchable();
    let index_query = || query(None, MarketSort::Index);
    assert_eq!(
        names(&index, &index_query()),
        vec!["dsh-weather", "dsh-auto-review", "dsh-notes"]
    );
    let mut filtered = index_query();
    filtered.labels = vec!["ui".to_owned()];
    assert_eq!(
        names(&index, &filtered),
        vec!["dsh-weather", "dsh-auto-review"]
    );
    let mut filtered = index_query();
    filtered.category = Some("work".to_owned());
    assert_eq!(
        names(&index, &filtered),
        vec!["dsh-auto-review", "dsh-notes"]
    );
    let mut filtered = index_query();
    filtered.labels = vec!["official".to_owned(), "ui".to_owned()];
    assert_eq!(names(&index, &filtered), vec!["dsh-auto-review"]);
    let mut filtered = index_query();
    filtered.category = Some("fun".to_owned());
    filtered.labels = vec!["official".to_owned()];
    assert!(names(&index, &filtered).is_empty());
    let mut filtered = index_query();
    filtered.category = Some("missing".to_owned());
    assert!(names(&index, &filtered).is_empty());
    let mut filtered = index_query();
    filtered.labels = vec!["missing".to_owned()];
    assert!(names(&index, &filtered).is_empty());
}

#[test]
fn matches_every_word_across_fields_with_prefix_and_fuzzy_rules() {
    let index = searchable();
    for (text, expected) in [
        ("revew", vec!["dsh-weather", "dsh-auto-review", "dsh-notes"]),
        ("auto", vec!["dsh-auto-review"]),
        ("forecast kim", vec!["dsh-weather"]),
        ("lint", vec!["dsh-auto-review"]),
        ("代码审查", vec!["dsh-auto-review"]),
        ("审", vec!["dsh-auto-review"]),
        ("查", vec!["dsh-auto-review"]),
        ("天気", vec!["dsh-weather"]),
        ("效率", vec!["dsh-auto-review", "dsh-notes"]),
        ("official", vec!["dsh-auto-review", "dsh-notes"]),
        ("KIM", vec!["dsh-weather"]),
        ("forecast lint", Vec::new()),
        ("dsx", Vec::new()),
        (" -- ", vec!["dsh-weather", "dsh-auto-review", "dsh-notes"]),
    ] {
        assert_eq!(
            names(&index, &query(Some(text), MarketSort::Index)),
            expected,
            "{text}"
        );
    }
}

#[test]
fn ranks_text_matches_by_relevance_and_relevance_without_text_is_index_order() {
    let index = searchable();
    let relevance = || query(None, MarketSort::Relevance);
    let mut review = relevance();
    review.text = Some("review".to_owned());
    let ranked = names(&index, &review);
    assert_eq!(ranked.first().map(String::as_str), Some("dsh-auto-review"));
    let mut checklist = relevance();
    checklist.text = Some("checklist review".to_owned());
    assert_eq!(names(&index, &checklist), vec!["dsh-notes"]);
    assert_eq!(
        names(&index, &relevance()),
        vec!["dsh-weather", "dsh-auto-review", "dsh-notes"]
    );
}

#[test]
fn orders_by_latest_publish_time_or_a_sort_key_with_missing_values_last() {
    let index = searchable();
    let published = |direction| query(None, MarketSort::Published { direction });
    assert_eq!(
        names(&index, &published(SortDirection::Desc)),
        vec!["dsh-auto-review", "dsh-weather", "dsh-notes"]
    );
    assert_eq!(
        names(&index, &published(SortDirection::Asc)),
        vec!["dsh-notes", "dsh-weather", "dsh-auto-review"]
    );
    let key = |id: &str, direction| {
        query(
            None,
            MarketSort::Key {
                id: id.to_owned(),
                direction,
            },
        )
    };
    assert_eq!(
        names(&index, &key("downloads", SortDirection::Desc)),
        vec!["dsh-auto-review", "dsh-weather", "dsh-notes"]
    );
    assert_eq!(
        names(&index, &key("downloads", SortDirection::Asc)),
        vec!["dsh-weather", "dsh-auto-review", "dsh-notes"]
    );
    assert_eq!(
        names(&index, &key("missing", SortDirection::Asc)),
        vec!["dsh-weather", "dsh-auto-review", "dsh-notes"]
    );
}

#[test]
fn pages_matches_with_their_total() {
    let index = searchable();
    let mut page = query(None, MarketSort::Index);
    page.limit = 2;
    let first = MarketSearch::new(&index).select(&page);
    assert_eq!(first.total, 3);
    assert_eq!(first.next_offset, Some(2));
    assert_eq!(
        first
            .entries
            .iter()
            .map(|plugin| plugin.name.as_str())
            .collect::<Vec<_>>(),
        vec!["dsh-weather", "dsh-auto-review"]
    );
    page.offset = 2;
    let last = MarketSearch::new(&index).select(&page);
    assert_eq!(last.total, 3);
    assert_eq!(last.next_offset, None);
    assert_eq!(
        last.entries
            .iter()
            .map(|plugin| plugin.name.as_str())
            .collect::<Vec<_>>(),
        vec!["dsh-notes"]
    );
    page.offset = 5;
    let empty = MarketSearch::new(&index).select(&page);
    assert!(empty.entries.is_empty());
    assert_eq!(empty.total, 3);
    assert_eq!(empty.next_offset, None);
}

#[test]
fn search_terms_split_cjk_runs_into_overlapping_pairs_and_the_last_character() {
    assert_eq!(search_terms("效率"), vec!["效率", "率"]);
    assert_eq!(
        search_terms("自动代码审查"),
        vec!["自动", "动代", "代码", "码审", "审查", "查"]
    );
    assert_eq!(
        search_terms("dsh-auto-review"),
        vec!["dsh", "auto", "review"]
    );
    assert_eq!(search_terms("KIM"), vec!["kim"]);
    assert!(search_terms(" -- ").is_empty());
}

const RUNTIME: &str = "0.2.3";
const OLD_COMMIT: &str = "1111111111111111111111111111111111111111";
const NEW_COMMIT: &str = "2222222222222222222222222222222222222222";

fn plugin_with(versions: Vec<Value>) -> dsh_plugin_market_index::MarketPlugin {
    let document = json!({
        "format": 1,
        "title": "Market",
        "plugins": [{"name": "dsh-x", "versions": versions}],
    });
    parse_market_index(&document, "https://market.example/index.json")
        .expect("index")
        .plugins
        .remove(0)
}

fn npm(version: &str, timestamp: i64, engines: Option<&str>) -> Value {
    let mut entry = release(version, json!({"publishTimestamp": timestamp}));
    if let Some(range) = engines {
        entry
            .as_object_mut()
            .expect("object")
            .insert("engines".to_owned(), json!({"dsh": range}));
    }
    entry
}

fn bundle(name: &str, version: Option<&str>, installed: bool) -> InstalledBundle {
    InstalledBundle {
        name: name.to_owned(),
        version: version.map(str::to_owned),
        installed,
        ..InstalledBundle::default()
    }
}

#[test]
fn annotates_versions_installs_and_the_default_version() {
    let plugin = plugin_with(vec![
        npm("1.0.0", 10, None),
        npm("1.2.0-rc.1", 20, None),
        npm("1.1.0", 30, None),
    ]);
    let listing =
        listing_of(&plugin, &[], &dsh_plugin_bridge::Exemptions::new(), RUNTIME).expect("listing");
    assert_eq!(listing.versions.len(), 3);
    assert_eq!(listing.versions[0].version, "1.2.0-rc.1");
    assert_eq!(
        listing.versions[0].install,
        dsh_plugin_market_index::MarketInstallTarget {
            spec: "dsh-x@1.2.0-rc.1".to_owned(),
            registry: None,
        }
    );
    assert_eq!(
        listing.versions[0].compatibility,
        MarketCompatibility::Compatible { compatible: true }
    );
    assert!(!listing.versions[0].update);
    assert_eq!(listing.default_version.as_deref(), Some("1.1.0"));
    assert_eq!(
        listing.installation,
        MarketInstallation {
            status: MarketInstallationStatus::NotInstalled,
            installed_version: None,
        }
    );
    assert_eq!(
        serde_json::to_value(&listing.versions[0].compatibility).expect("json"),
        json!({"compatible": true})
    );
}

#[test]
fn selects_a_prerelease_default_only_when_every_version_is_a_prerelease() {
    let only_prerelease = plugin_with(vec![
        npm("2.0.0-rc.2", 20, None),
        npm("2.0.0-rc.1", 10, None),
    ]);
    let listing = listing_of(
        &only_prerelease,
        &[],
        &dsh_plugin_bridge::Exemptions::new(),
        RUNTIME,
    )
    .expect("listing");
    assert_eq!(listing.default_version.as_deref(), Some("2.0.0-rc.2"));
}

#[test]
fn skips_incompatible_versions_for_the_default_and_reports_the_issue() {
    let plugin = plugin_with(vec![
        npm("2.0.0", 20, Some(">=1.0.0")),
        npm("1.0.0", 10, Some(">=0.1.0")),
    ]);
    let listing =
        listing_of(&plugin, &[], &dsh_plugin_bridge::Exemptions::new(), RUNTIME).expect("listing");
    assert_eq!(listing.default_version.as_deref(), Some("1.0.0"));
    let incompatible = &listing.versions[0].compatibility;
    assert!(!incompatible.is_compatible());
    match incompatible {
        MarketCompatibility::Incompatible {
            compatible,
            runtime_version,
            requirements,
            exempted,
        } => {
            assert!(!compatible);
            assert_eq!(runtime_version, RUNTIME);
            assert_eq!(
                requirements.get("engines.dsh").map(String::as_str),
                Some(">=1.0.0")
            );
            assert!(!exempted);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn reports_an_exemption_without_treating_the_version_as_compatible() {
    let plugin = plugin_with(vec![npm("2.0.0", 20, Some(">=1.0.0"))]);
    let mut exemptions = dsh_plugin_bridge::Exemptions::new();
    exemptions.insert("dsh-x@2.0.0".to_owned(), vec![RUNTIME.to_owned()]);
    let listing = listing_of(&plugin, &[], &exemptions, RUNTIME).expect("listing");
    assert!(matches!(
        &listing.versions[0].compatibility,
        MarketCompatibility::Incompatible { exempted: true, .. }
    ));
    assert!(listing.default_version.is_none());
}

#[test]
fn computes_every_installation_status() {
    let plugin = plugin_with(vec![npm("2.0.0", 20, None), npm("1.0.0", 10, None)]);
    fn listing(
        plugin: &dsh_plugin_market_index::MarketPlugin,
        bundles: &[InstalledBundle],
    ) -> MarketInstallation {
        listing_of(
            plugin,
            bundles,
            &dsh_plugin_bridge::Exemptions::new(),
            RUNTIME,
        )
        .expect("listing")
        .installation
    }
    assert_eq!(
        listing(&plugin, &[]),
        MarketInstallation {
            status: MarketInstallationStatus::NotInstalled,
            installed_version: None,
        }
    );
    assert_eq!(
        listing(&plugin, &[bundle("dsh-x", Some("2.0.0"), true)]),
        MarketInstallation {
            status: MarketInstallationStatus::Installed,
            installed_version: Some("2.0.0".to_owned()),
        }
    );
    assert_eq!(
        listing(&plugin, &[bundle("dsh-x", Some("1.0.0"), true)]),
        MarketInstallation {
            status: MarketInstallationStatus::UpdateAvailable,
            installed_version: Some("1.0.0".to_owned()),
        }
    );
    assert_eq!(
        listing(&plugin, &[bundle("dsh-x", Some("3.0.0"), true)]),
        MarketInstallation {
            status: MarketInstallationStatus::DifferentVersion,
            installed_version: Some("3.0.0".to_owned()),
        }
    );
    assert_eq!(
        listing(&plugin, &[bundle("dsh-x", Some("not-semver"), true)]),
        MarketInstallation {
            status: MarketInstallationStatus::DifferentVersion,
            installed_version: Some("not-semver".to_owned()),
        }
    );
    assert_eq!(
        listing(&plugin, &[bundle("dsh-x", None, false)]),
        MarketInstallation {
            status: MarketInstallationStatus::NotInstalled,
            installed_version: None,
        }
    );
    let mut provided = bundle("dsh-x", Some("9.9.9"), false);
    provided.availability = Some("installation".to_owned());
    assert_eq!(
        listing(&plugin, &[provided]),
        MarketInstallation {
            status: MarketInstallationStatus::Provided,
            installed_version: Some("9.9.9".to_owned()),
        }
    );
}

#[test]
fn marks_a_git_update_only_for_a_newer_commit_in_the_same_directory() {
    let document = json!({
        "format": 1,
        "title": "Market",
        "plugins": [{
            "name": "dsh-x",
            "versions": [{
                "version": "2.0.0",
                "publishTimestamp": 20,
                "source": {
                    "type": "git",
                    "url": "https://github.com/o/r",
                    "commit": NEW_COMMIT,
                    "path": "packages/x",
                },
            }],
        }],
    });
    let plugin = parse_market_index(&document, "https://market.example/index.json")
        .expect("index")
        .plugins
        .remove(0);
    let source = format!("git+https://github.com/o/r.git#{OLD_COMMIT}&path:/packages/x");
    let mut installed = bundle("dsh-x", Some("1.0.0"), true);
    installed.update = Some("git".to_owned());
    installed.source = Some(source);
    let listing = listing_of(
        &plugin,
        &[installed.clone()],
        &dsh_plugin_bridge::Exemptions::new(),
        RUNTIME,
    )
    .expect("listing");
    assert!(listing.versions[0].update);
    assert_eq!(
        listing.versions[0].install.spec,
        format!("git+https://github.com/o/r.git#{NEW_COMMIT}&path:/packages/x")
    );

    installed.source = Some(format!(
        "git+https://github.com/o/r.git#{OLD_COMMIT}&path:/packages/other"
    ));
    let listing = listing_of(
        &plugin,
        &[installed],
        &dsh_plugin_bridge::Exemptions::new(),
        RUNTIME,
    )
    .expect("listing");
    assert!(!listing.versions[0].update);
}

#[test]
fn normalizes_http_and_git_index_urls() {
    assert_eq!(
        normalize_index_url(" HTTPS://Market.Example/Index.JSON ").expect("url"),
        "https://market.example/Index.JSON"
    );
    assert_eq!(
        normalize_index_url("git+https://github.com/team/plugins").expect("git url"),
        "git+https://github.com/team/plugins.git"
    );
    // Only `git+` addresses are Git sources here; the shorthand form is not an
    // absolute URL and is rejected like the oracle's `new URL` fallback.
    assert_eq!(
        normalize_index_url("git@github.com:team/plugins")
            .expect_err("shorthand")
            .details()["reason"],
        json!("not-absolute")
    );
}

#[test]
fn refuses_invalid_index_urls_with_their_codes_and_details() {
    let cases = [
        ("not a url", "not-absolute"),
        ("ftp://market.example/index.json", "scheme"),
        (
            "https://user:pw@market.example/index.json",
            "credentials-or-fragment",
        ),
        (
            "https://market.example/index.json#main",
            "credentials-or-fragment",
        ),
        ("git+https://git.example/?token=x", "git-source"),
    ];
    for (url, reason) in cases {
        let error = normalize_index_url(url).expect_err(url);
        assert_eq!(error.code(), "plugin-market/invalid-index-url");
        assert_eq!(error.details()["reason"], json!(reason), "{url}");
    }
    assert_eq!(
        normalize_index_url("not a url")
            .expect_err("relative")
            .message(),
        "Not an absolute URL: not a url"
    );
    assert_eq!(
        normalize_index_url("ftp://market.example/index.json")
            .expect_err("scheme")
            .message(),
        "Index URLs use http or https: ftp://market.example/index.json"
    );
}

#[test]
fn reports_each_configured_source_with_its_refusal_and_counts_exact_duplicates_once() {
    let sources = index_sources(&[
        "https://market.example/index.json".to_owned(),
        "https://market.example/index.json".to_owned(),
        "HTTPS://Market.Example/index.json".to_owned(),
        "not a url".to_owned(),
    ]);
    assert_eq!(sources.len(), 3);
    assert_eq!(sources[0].url, "https://market.example/index.json");
    assert!(sources[0].usable());
    assert_eq!(
        sources[1].error.as_deref(),
        Some("Index URL is not in canonical form; use https://market.example/index.json")
    );
    assert_eq!(
        sources[2].error.as_deref(),
        Some("Not an absolute URL: not a url")
    );
}

#[test]
fn normalizes_a_new_list_beside_configured_sources_and_rejects_repeats() {
    let configured = vec!["not a url".to_owned()];
    let normalized = normalize_index_list(
        &configured,
        &[
            "not a url".to_owned(),
            "https://market.example/index.json".to_owned(),
        ],
    )
    .expect("list");
    assert_eq!(
        normalized,
        vec![
            "not a url".to_owned(),
            "https://market.example/index.json".to_owned()
        ]
    );
    let error = normalize_index_list(
        &configured,
        &[
            "https://market.example/index.json".to_owned(),
            "https://MARKET.example/index.json".to_owned(),
        ],
    )
    .expect_err("duplicate");
    assert_eq!(error.code(), "plugin-market/invalid-index-url");
    assert_eq!(error.details()["reason"], json!("duplicate"));
    assert!(error.message().contains("listed twice"));
}

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const INDEX_URL: &str = "https://market.example/index.json";

fn body() -> Vec<u8> {
    json!({
        "format": 1,
        "title": "Market",
        "description": "Bundles",
        "plugins": [
            {"name": "dsh-a", "versions": [{"version": "1.0.0", "publishTimestamp": 10, "source": {"type": "npm"}}]},
            {"name": "dsh-b", "versions": [{"version": "2.0.0", "publishTimestamp": 20, "source": {"type": "npm"}}]},
        ],
    })
    .to_string()
    .into_bytes()
}

#[derive(Default)]
struct FakeFetcher {
    bodies: Mutex<HashMap<String, Result<Vec<u8>, String>>>,
    calls: AtomicUsize,
}

impl FakeFetcher {
    fn with(url: &str, body: Vec<u8>) -> Arc<Self> {
        let fetcher = Self::default();
        fetcher
            .bodies
            .lock()
            .expect("bodies")
            .insert(url.to_owned(), Ok(body));
        Arc::new(fetcher)
    }

    fn set(&self, url: &str, body: Result<Vec<u8>, String>) {
        self.bodies
            .lock()
            .expect("bodies")
            .insert(url.to_owned(), body);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl MarketFetcher for FakeFetcher {
    async fn fetch(
        &self,
        url: &str,
        _timeout_ms: u64,
        _max_bytes: usize,
        _cancellation: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<Vec<u8>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.bodies
            .lock()
            .expect("bodies")
            .get(url)
            .cloned()
            .unwrap_or_else(|| Err("missing".to_owned()))
    }
}

struct BlockingFetcher {
    calls: AtomicUsize,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    body: Vec<u8>,
}

#[async_trait::async_trait]
impl MarketFetcher for BlockingFetcher {
    async fn fetch(
        &self,
        _url: &str,
        _timeout_ms: u64,
        _max_bytes: usize,
        _cancellation: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<Vec<u8>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        self.release.notified().await;
        Ok(self.body.clone())
    }
}

#[derive(Default)]
struct FakeClock(AtomicU64);

impl FakeClock {
    fn at(now: u64) -> Arc<Self> {
        let clock = Self::default();
        clock.0.store(now, Ordering::SeqCst);
        Arc::new(clock)
    }

    fn advance(&self, by: u64) {
        self.0.fetch_add(by, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn market(
    fetcher: Arc<dyn MarketFetcher>,
    clock: Arc<dyn Clock>,
    indexes: &[&str],
) -> PluginMarket {
    PluginMarket::new(
        MarketConfig::default().with_indexes(indexes.iter().copied()),
        fetcher,
        Arc::new(StaticProfile {
            runtime_version: "0.2.3".to_owned(),
            ..StaticProfile::default()
        }),
    )
    .with_clock(clock)
}

fn index_query() -> MarketQuery {
    MarketQuery {
        text: None,
        category: None,
        labels: Vec::new(),
        sort: MarketSort::Index,
        offset: 0,
        limit: 100,
    }
}

#[tokio::test]
async fn list_indexes_reports_unusable_sources_and_titles_from_the_last_read() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let market = market(
        fetcher,
        FakeClock::at(1_000),
        &[INDEX_URL, "HTTPS://Market.Example/index.json", "not a url"],
    );
    let before = market.list_indexes();
    assert_eq!(before.len(), 3);
    assert_eq!(before[0].url, INDEX_URL);
    assert!(before[0].title.is_none());
    assert_eq!(
        before[1].error.as_deref(),
        Some("Index URL is not in canonical form; use https://market.example/index.json")
    );
    assert_eq!(
        before[2].error.as_deref(),
        Some("Not an absolute URL: not a url")
    );

    market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect("search");
    let after = market.list_indexes();
    assert!(after[0].title.is_some());
    assert_eq!(
        after[0].description.as_ref().map(|text| text.variants()),
        Some(vec!["Bundles"])
    );
}

#[tokio::test]
async fn search_fetches_once_caches_until_ttl_and_refresh_forces_a_read() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let clock = FakeClock::at(1_000);
    let market = market(fetcher.clone(), clock.clone(), &[INDEX_URL]);
    let first = market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect("first");
    assert_eq!(fetcher.calls(), 1);
    assert_eq!(first.fetched_at, 1_000);
    market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect("cached");
    assert_eq!(fetcher.calls(), 1);

    clock.advance(600_001);
    // A caller that names the cached document's fetch time keeps using it even
    // after the TTL expired.
    let pinned = market
        .search(INDEX_URL, &index_query(), false, Some(first.fetched_at))
        .await
        .expect("pinned");
    assert_eq!(pinned.fetched_at, first.fetched_at);
    assert_eq!(fetcher.calls(), 1);

    let stale = market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect("stale");
    assert_eq!(fetcher.calls(), 2);
    assert_eq!(stale.fetched_at, clock.now_ms());

    market
        .search(INDEX_URL, &index_query(), true, None)
        .await
        .expect("refresh");
    assert_eq!(fetcher.calls(), 3);
}

#[tokio::test]
async fn search_annotates_entries_and_pages() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let market = market(fetcher, FakeClock::at(5), &[INDEX_URL]);
    let mut query = index_query();
    query.limit = 1;
    let page = market
        .search(INDEX_URL, &query, false, None)
        .await
        .expect("search");
    assert_eq!(page.total, 2);
    assert_eq!(page.next_offset, Some(1));
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].name, "dsh-a");
    assert_eq!(page.entries[0].versions[0].install.spec, "dsh-a@1.0.0");
    assert_eq!(
        page.entries[0].installation.status,
        MarketInstallationStatus::NotInstalled
    );
    query.offset = 1;
    let last = market
        .search(INDEX_URL, &query, false, None)
        .await
        .expect("last");
    assert_eq!(last.next_offset, None);
    assert_eq!(last.entries[0].name, "dsh-b");
}

#[tokio::test]
async fn fetch_failures_are_remembered_and_cleared_by_a_later_read() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    fetcher.set(INDEX_URL, Err("HTTP 500".to_owned()));
    let clock = FakeClock::at(1_000);
    let market = market(fetcher.clone(), clock.clone(), &[INDEX_URL]);
    let error = market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect_err("fetch failed")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(error.code(), "plugin-market/fetch-failed");
    assert_eq!(
        error.message(),
        format!("Could not fetch {INDEX_URL}: HTTP 500")
    );
    assert_eq!(
        market.list_indexes()[0].error.as_deref(),
        Some(format!("Could not fetch {INDEX_URL}: HTTP 500").as_str())
    );

    clock.advance(1);
    fetcher.set(INDEX_URL, Ok(body()));
    market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect("recovered");
    assert!(market.list_indexes()[0].error.is_none());
}

#[tokio::test]
async fn invalid_bodies_are_invalid_index_with_a_json_path() {
    let fetcher = Arc::new(FakeFetcher::default());
    fetcher.set(INDEX_URL, Ok(b"{not json".to_vec()));
    let market = market(fetcher, FakeClock::at(1), &[INDEX_URL]);
    let error = market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect_err("invalid")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(error.code(), "plugin-market/invalid-index");
    assert_eq!(error.details()["path"], json!("$"));
    assert!(error.message().starts_with(INDEX_URL));
}

#[tokio::test]
async fn unknown_and_noncanonical_sources_are_refused() {
    let fetcher = Arc::new(FakeFetcher::default());
    let market = market(
        fetcher,
        FakeClock::at(1),
        &["HTTPS://Market.Example/index.json"],
    );
    let unknown = market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect_err("unknown")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(unknown.code(), "plugin-market/unknown-index");

    let noncanonical = market
        .search(
            "HTTPS://Market.Example/index.json",
            &index_query(),
            false,
            None,
        )
        .await
        .expect_err("noncanonical")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(noncanonical.code(), "plugin-market/invalid-index-url");
    assert_eq!(noncanonical.details()["reason"], json!("configured"));
}

#[tokio::test]
async fn the_page_limit_is_validated() {
    let fetcher = Arc::new(FakeFetcher::default());
    let market = market(fetcher, FakeClock::at(1), &[INDEX_URL]);
    for limit in [0, MAX_LIMIT + 1] {
        let mut query = index_query();
        query.limit = limit;
        let error = market
            .search(INDEX_URL, &query, false, None)
            .await
            .expect_err("limit")
            .remote()
            .expect("remote")
            .clone();
        assert_eq!(error.code(), "plugin-market/invalid-query");
        assert_eq!(error.details()["field"], json!("limit"));
    }
}

#[tokio::test]
async fn concurrent_reads_share_one_fetch() {
    let fetcher = Arc::new(BlockingFetcher {
        calls: AtomicUsize::new(0),
        started: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        body: body(),
    });
    let market = Arc::new(market(fetcher.clone(), FakeClock::at(1_000), &[INDEX_URL]));
    let first = {
        let market = market.clone();
        tokio::spawn(async move { market.search(INDEX_URL, &index_query(), false, None).await })
    };
    fetcher.started.notified().await;
    let second = {
        let market = market.clone();
        tokio::spawn(async move { market.search(INDEX_URL, &index_query(), false, None).await })
    };
    tokio::task::yield_now().await;
    fetcher.release.notify_one();
    let (first, second) = tokio::join!(first, second);
    first.expect("join").expect("first");
    second.expect("join").expect("second");
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
}

fn args(
    action: MarketToolAction,
    target: Option<&str>,
    name: Option<&str>,
    query: Option<&str>,
    offset: Option<i64>,
    limit: Option<i64>,
) -> MarketToolArgs {
    MarketToolArgs {
        action,
        target: target.map(str::to_owned),
        name: name.map(str::to_owned),
        query: query.map(str::to_owned),
        offset,
        limit,
    }
}

#[tokio::test]
async fn tool_lists_indexes_and_filters_an_invalid_git_address() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let market = market(
        fetcher,
        FakeClock::at(1),
        &[
            INDEX_URL,
            "not a url",
            "git+https://user:pw@git.example/team/plugins",
        ],
    );
    let before = execute(
        &market,
        &args(MarketToolAction::ListIndexes, None, None, None, None, None),
        None,
    )
    .await
    .expect("list");
    let before: Value = serde_json::from_str(&before).expect("json");
    assert_eq!(before["indexes"].as_array().expect("array").len(), 2);
    assert_eq!(before["indexes"][0]["url"], json!(INDEX_URL));
    assert_eq!(before["indexes"][0]["title"], Value::Null);
    assert_eq!(
        before["indexes"][1]["error"],
        json!("Not an absolute URL: not a url")
    );

    market
        .search(INDEX_URL, &index_query(), false, None)
        .await
        .expect("search");
    let after = execute(
        &market,
        &args(MarketToolAction::ListIndexes, None, None, None, None, None),
        None,
    )
    .await
    .expect("list");
    let after: Value = serde_json::from_str(&after).expect("json");
    assert_eq!(after["indexes"][0]["title"], json!("Market"));
}

#[tokio::test]
async fn tool_lists_plugins_with_default_version_and_paging() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let market = market(fetcher, FakeClock::at(1), &[INDEX_URL]);
    let first = execute(
        &market,
        &args(
            MarketToolAction::ListPlugins,
            Some(INDEX_URL),
            None,
            None,
            None,
            Some(1),
        ),
        None,
    )
    .await
    .expect("list");
    let first: Value = serde_json::from_str(&first).expect("json");
    assert_eq!(first["index"], json!("Market"));
    assert_eq!(first["total"], json!(2));
    assert_eq!(first["nextOffset"], json!(1));
    assert_eq!(first["entries"].as_array().expect("entries").len(), 1);
    assert_eq!(first["entries"][0]["name"], json!("dsh-a"));
    assert_eq!(first["entries"][0]["title"], json!("dsh-a"));
    assert_eq!(first["entries"][0]["versionCount"], json!(1));
    assert_eq!(
        first["entries"][0]["defaultVersion"]["version"],
        json!("1.0.0")
    );
    assert_eq!(
        first["entries"][0]["defaultVersion"]["published"],
        json!("1970-01-01T00:00:10.000Z")
    );
    assert_eq!(
        first["entries"][0]["defaultVersion"]["install"]["target"],
        json!("dsh-a@1.0.0")
    );

    let last = execute(
        &market,
        &args(
            MarketToolAction::ListPlugins,
            Some(INDEX_URL),
            None,
            None,
            Some(1),
            Some(1),
        ),
        None,
    )
    .await
    .expect("list");
    let last: Value = serde_json::from_str(&last).expect("json");
    assert_eq!(last["entries"][0]["name"], json!("dsh-b"));
    assert_eq!(last["nextOffset"], Value::Null);
}

#[tokio::test]
async fn tool_uses_relevance_for_a_nonblank_query() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let market = market(fetcher, FakeClock::at(1), &[INDEX_URL]);
    let result = execute(
        &market,
        &args(
            MarketToolAction::ListPlugins,
            Some(INDEX_URL),
            None,
            Some("dsh-b"),
            None,
            None,
        ),
        None,
    )
    .await
    .expect("list");
    let result: Value = serde_json::from_str(&result).expect("json");
    assert_eq!(result["entries"].as_array().expect("entries").len(), 1);
    assert_eq!(result["entries"][0]["name"], json!("dsh-b"));
}

#[tokio::test]
async fn tool_lists_versions_and_reports_an_unlisted_bundle() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let market = market(fetcher, FakeClock::at(1), &[INDEX_URL]);
    let result = execute(
        &market,
        &args(
            MarketToolAction::ListVersions,
            Some(INDEX_URL),
            Some("dsh-a"),
            None,
            None,
            None,
        ),
        None,
    )
    .await
    .expect("list");
    let result: Value = serde_json::from_str(&result).expect("json");
    assert_eq!(result["name"], json!("dsh-a"));
    assert_eq!(result["defaultVersion"], json!("1.0.0"));
    assert_eq!(result["total"], json!(1));
    assert_eq!(result["nextOffset"], Value::Null);
    assert_eq!(result["versions"][0]["version"], json!("1.0.0"));

    let missing = execute(
        &market,
        &args(
            MarketToolAction::ListVersions,
            Some(INDEX_URL),
            Some("missing"),
            None,
            None,
            None,
        ),
        None,
    )
    .await
    .expect_err("missing");
    assert_eq!(missing.code, "PLUGIN_MARKET_PLUGIN_NOT_FOUND");
    assert_eq!(
        missing.message,
        format!("missing is not listed in {INDEX_URL}")
    );
}

#[tokio::test]
async fn tool_requires_arguments_and_valid_pages() {
    let fetcher = FakeFetcher::with(INDEX_URL, body());
    let market = market(fetcher, FakeClock::at(1), &[INDEX_URL]);
    let cases = [
        (
            args(MarketToolAction::ListPlugins, None, None, None, None, None),
            "invalid arguments: target index URL is required",
        ),
        (
            args(
                MarketToolAction::ListVersions,
                Some(INDEX_URL),
                None,
                None,
                None,
                None,
            ),
            "invalid arguments: name is required",
        ),
        (
            args(
                MarketToolAction::ListPlugins,
                Some(INDEX_URL),
                None,
                None,
                Some(-1),
                None,
            ),
            "invalid arguments: offset must be a non-negative integer and limit must be an integer from 1 to 100",
        ),
        (
            args(
                MarketToolAction::ListPlugins,
                Some(INDEX_URL),
                None,
                None,
                None,
                Some(101),
            ),
            "invalid arguments: offset must be a non-negative integer and limit must be an integer from 1 to 100",
        ),
    ];
    for (args, message) in cases {
        let error = execute(&market, &args, None).await.expect_err("invalid");
        assert_eq!(error.code, "INVALID_ARGS");
        assert_eq!(error.message, message);
    }
}

#[tokio::test]
async fn tool_maps_market_failures() {
    let fetcher = FakeFetcher::default();
    let market = market(Arc::new(fetcher), FakeClock::at(1), &[INDEX_URL]);
    let unknown = execute(
        &market,
        &args(
            MarketToolAction::ListPlugins,
            Some("https://other.example/index.json"),
            None,
            None,
            None,
            None,
        ),
        None,
    )
    .await
    .expect_err("unknown");
    assert_eq!(unknown.code, "PLUGIN_MARKET_INDEX_NOT_FOUND");
}

#[test]
fn english_truncates_to_300_utf16_units() {
    use dsh_plugin_market_index::LocalizedText;
    let long = LocalizedText::Plain("a".repeat(301));
    assert_eq!(english(Some(&long)), Some(format!("{}…", "a".repeat(300))));
    let emoji = LocalizedText::Plain(format!("{}😀", "a".repeat(299)));
    assert_eq!(english(Some(&emoji)), Some(format!("{}…", "a".repeat(299))));
    assert_eq!(
        english(Some(&LocalizedText::Plain("short".to_owned()))),
        Some("short".to_owned())
    );
    let localized = LocalizedText::Localized(std::collections::BTreeMap::from([
        ("en".to_owned(), "English".to_owned()),
        ("zh".to_owned(), "中文".to_owned()),
    ]));
    assert_eq!(english(Some(&localized)), Some("English".to_owned()));
}

#[test]
fn iso_timestamps_match_the_javascript_rendering() {
    assert_eq!(iso_timestamp(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(iso_timestamp(1_700_000_000), "2023-11-14T22:13:20.000Z");
    assert_eq!(iso_timestamp(1_790_476_800), "2026-09-27T02:40:00.000Z");
}

use crate::detail::{
    DetailClock, DetailLimits, DetailLocation, DetailReader, PluginDetail, PluginDetailOrigin,
    RepositoryLocation, RepositorySource, manifest_repository, repository_of,
};
use dsh_plugin_detail::{
    DetailFailure, DetailFailureReason, DetailFetchError, DetailFetcher, DetailFiles, FoundFile,
    RepositoryCache, RepositoryFileOptions, RepositoryRef,
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

struct DetailMemory {
    key: String,
    contents: BTreeMap<String, String>,
    reads: Arc<Mutex<Vec<String>>>,
}

impl DetailMemory {
    fn new(key: &str, contents: &[(&str, &str)]) -> Self {
        Self {
            key: key.to_owned(),
            contents: contents
                .iter()
                .map(|(path, body)| ((*path).to_owned(), (*body).to_owned()))
                .collect(),
            reads: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait::async_trait]
impl DetailFiles for DetailMemory {
    fn key(&self) -> &str {
        &self.key
    }

    async fn read(
        &self,
        path: &str,
        max_bytes: usize,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        self.reads.lock().expect("reads").push(path.to_owned());
        let Some(value) = self.contents.get(path) else {
            return Ok(None);
        };
        if value.len() > max_bytes {
            return Err(DetailFailure::new(DetailFailureReason::TooLarge, path));
        }
        Ok(Some(value.as_bytes().to_vec()))
    }

    async fn readme(
        &self,
        dir: &str,
        max_bytes: usize,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let names: Vec<String> = self
            .contents
            .keys()
            .filter(|path| path.starts_with(&prefix))
            .map(|path| path[prefix.len()..].to_owned())
            .collect();
        let Some(name) = dsh_plugin_detail::readme_name(&names) else {
            return Ok(None);
        };
        let path = format!("{prefix}{name}");
        Ok(self
            .read(&path, max_bytes, cancellation)
            .await?
            .map(|bytes| FoundFile { path, bytes }))
    }
}

struct MapFetch {
    bodies: BTreeMap<String, String>,
}

impl MapFetch {
    fn new(entries: &[(&str, &str)]) -> Arc<Self> {
        Arc::new(Self {
            bodies: entries
                .iter()
                .map(|(url, body)| ((*url).to_owned(), (*body).to_owned()))
                .collect(),
        })
    }
}

#[async_trait::async_trait]
impl DetailFetcher for MapFetch {
    async fn get(
        &self,
        url: &str,
        _max_bytes: usize,
        _timeout_ms: u64,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, DetailFetchError> {
        match self.bodies.get(url) {
            Some(body) => Ok(body.as_bytes().to_vec()),
            None => Err(DetailFetchError::Status(404)),
        }
    }
}

struct PublicCache;

#[async_trait::async_trait]
impl RepositoryCache for PublicCache {
    async fn is_public(&self, _url: &str) -> Result<bool, DetailFailure> {
        Ok(true)
    }

    async fn read(
        &self,
        _url: &str,
        _commit: Option<&str>,
        _path: &str,
        _max_bytes: usize,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Option<Vec<u8>>, DetailFailure> {
        Ok(None)
    }

    async fn readme(
        &self,
        _url: &str,
        _commit: Option<&str>,
        _dir: &str,
        _max_bytes: usize,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<Option<FoundFile>, DetailFailure> {
        Ok(None)
    }
}

fn detail_options(fetcher: Arc<dyn DetailFetcher>) -> RepositoryFileOptions {
    RepositoryFileOptions {
        gitlab_hosts: Vec::new(),
        fetcher,
        timeout_ms: 1_000,
        cache: Arc::new(PublicCache),
    }
}

fn reader(fetcher: Arc<dyn DetailFetcher>) -> DetailReader {
    DetailReader::new(
        DetailLimits {
            max_document_bytes: 100,
            max_image_bytes: 10,
            ttl_ms: 60_000,
        },
        detail_options(fetcher),
    )
}

fn location(files: Option<Arc<dyn DetailFiles>>, repository: RepositorySource) -> DetailLocation {
    DetailLocation {
        files,
        dir: String::new(),
        repository,
    }
}

#[derive(Default)]
struct DetailFakeClock(AtomicU64);

impl DetailFakeClock {
    fn new(now: u64) -> Arc<Self> {
        let clock = Self::default();
        clock.0.store(now, Ordering::SeqCst);
        Arc::new(clock)
    }

    fn advance(&self, by: u64) {
        self.0.fetch_add(by, Ordering::SeqCst);
    }
}

impl DetailClock for DetailFakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[test]
fn parses_repositories_from_manifests_and_pages() {
    assert_eq!(
        manifest_repository(Some(&serde_json::json!("github:o/r"))),
        Some(RepositoryLocation {
            host: "github.com".to_owned(),
            project: "o/r".to_owned(),
            url: "https://github.com/o/r.git".to_owned(),
            directory: String::new(),
        })
    );
    assert_eq!(
        manifest_repository(Some(&serde_json::json!({
            "type": "git",
            "url": "git+https://gitlab.com/g/s/p.git#main",
            "directory": "./packages/a/",
        }))),
        Some(RepositoryLocation {
            host: "gitlab.com".to_owned(),
            project: "g/s/p".to_owned(),
            url: "https://gitlab.com/g/s/p.git".to_owned(),
            directory: "packages/a".to_owned(),
        })
    );
    assert_eq!(
        manifest_repository(Some(&serde_json::json!({
            "url": "git+https://git.example:8443/team/repo.git",
            "directory": "../x",
        })))
        .expect("repo")
        .directory,
        ""
    );
    assert_eq!(
        manifest_repository(Some(
            &serde_json::json!({"url": "github:o/r", "directory": "/abs"})
        ))
        .expect("repo")
        .directory,
        ""
    );
    for value in [
        serde_json::json!(null),
        serde_json::json!(7),
        serde_json::json!({"url": 7}),
        serde_json::json!("not a repository"),
        serde_json::json!("ftp://git.example/a/b"),
        serde_json::json!("https://git.example/one"),
        serde_json::json!("gist:abc"),
    ] {
        assert_eq!(manifest_repository(Some(&value)), None, "{value}");
    }
    assert_eq!(
        repository_of("https://github.com/o/r/tree/main/pkg"),
        Some(RepositoryRef {
            host: "github.com".to_owned(),
            project: "o/r".to_owned(),
            url: "https://github.com/o/r.git".to_owned()
        })
    );
    assert_eq!(
        repository_of("https://git.corp.example/g/p/-/tree/main"),
        Some(RepositoryRef {
            host: "git.corp.example".to_owned(),
            project: "g/p".to_owned(),
            url: "https://git.corp.example/g/p.git".to_owned()
        })
    );
    assert_eq!(repository_of("https://user:pw@git.example/a/b"), None);
    assert_eq!(
        repository_of("http://intranet/a/b/"),
        Some(RepositoryRef {
            host: "intranet".to_owned(),
            project: "a/b".to_owned(),
            url: "http://intranet/a/b.git".to_owned()
        })
    );
}

#[tokio::test]
async fn reads_the_package_document_first_and_reports_invalid_ones() {
    let fetcher = MapFetch::new(&[]);
    let details = reader(fetcher);
    let files = Arc::new(DetailMemory::new(
        "npm:a@1",
        &[
            ("locale/en.json", r#"{"meta":{"detail":"guide/DETAIL.md"}}"#),
            ("guide/DETAIL.md", "# Detail"),
            ("README.md", "# Readme"),
        ],
    ));
    let read = details
        .read(
            &location(Some(files.clone()), RepositorySource::None),
            &["en".to_owned()],
            false,
            None,
        )
        .await
        .expect("read");
    assert!(matches!(
        read,
        PluginDetail::Found { origin: PluginDetailOrigin::Locale, ref markdown, .. } if markdown == "# Detail"
    ));
    let readme = Arc::new(DetailMemory::new("npm:r@1", &[("README.md", "# Readme")]));
    assert!(matches!(
        details
            .read(
                &location(Some(readme), RepositorySource::None),
                &["en".to_owned()],
                false,
                None,
            )
            .await
            .expect("read"),
        PluginDetail::Found {
            origin: PluginDetailOrigin::Readme,
            ..
        }
    ));
    let missing = Arc::new(DetailMemory::new(
        "npm:b@1",
        &[("locale/en.json", r#"{"meta":{"detail":"GONE.md"}}"#)],
    ));
    let error = details
        .read(
            &location(Some(missing), RepositorySource::None),
            &["en".to_owned()],
            false,
            None,
        )
        .await
        .expect_err("missing");
    assert_eq!(error.reason, DetailFailureReason::Invalid);
}

#[tokio::test]
async fn reads_the_repository_readme_from_a_manifest_or_direct_location() {
    let fetcher = MapFetch::new(&[
        (
            "https://raw.githubusercontent.com/o/r/HEAD/packages/a/README.md",
            "# Repo A",
        ),
        (
            "https://raw.githubusercontent.com/o/r/HEAD/README.md",
            "# Repo",
        ),
    ]);
    let details = reader(fetcher);
    let files = Arc::new(DetailMemory::new(
        "npm:a@1",
        &[(
            "package.json",
            r#"{"repository":{"url":"github:o/r","directory":"packages/a"}}"#,
        )],
    ));
    let read = details
        .read(
            &location(Some(files), RepositorySource::Manifest),
            &["en".to_owned()],
            false,
            None,
        )
        .await
        .expect("manifest");
    assert!(matches!(
        read,
        PluginDetail::Found { origin: PluginDetailOrigin::Repository, ref markdown, .. } if markdown == "# Repo A"
    ));
    let empty = Arc::new(DetailMemory::new("npm:b@1", &[]));
    assert_eq!(
        details
            .read(
                &location(Some(empty), RepositorySource::Manifest),
                &["en".to_owned()],
                false,
                None,
            )
            .await
            .expect("none"),
        PluginDetail::None
    );
    let malformed = Arc::new(DetailMemory::new("npm:c@1", &[("package.json", "{")]));
    assert_eq!(
        details
            .read(
                &location(Some(malformed), RepositorySource::Manifest),
                &["en".to_owned()],
                false,
                None,
            )
            .await
            .expect("none"),
        PluginDetail::None
    );
    let repository = RepositoryLocation {
        host: "github.com".to_owned(),
        project: "o/r".to_owned(),
        url: "https://github.com/o/r.git".to_owned(),
        directory: String::new(),
    };
    assert!(matches!(
        details
            .read(
                &location(None, RepositorySource::Location(repository.clone())),
                &["en".to_owned()],
                false,
                None,
            )
            .await
            .expect("direct"),
        PluginDetail::Found {
            origin: PluginDetailOrigin::Repository,
            ..
        }
    ));
    let missing = RepositoryLocation {
        directory: "missing".to_owned(),
        ..repository
    };
    assert_eq!(
        details
            .read(
                &location(None, RepositorySource::Location(missing)),
                &["en".to_owned()],
                false,
                None,
            )
            .await
            .expect("missing"),
        PluginDetail::None
    );
    assert_eq!(
        details
            .read(
                &location(None, RepositorySource::None),
                &["en".to_owned()],
                false,
                None,
            )
            .await
            .expect("none"),
        PluginDetail::None
    );
}

#[tokio::test]
async fn reports_a_failed_declared_repository() {
    struct Offline;
    #[async_trait::async_trait]
    impl DetailFetcher for Offline {
        async fn get(
            &self,
            url: &str,
            _max_bytes: usize,
            _timeout_ms: u64,
            _cancellation: Option<&CancellationToken>,
        ) -> Result<Vec<u8>, DetailFetchError> {
            Err(DetailFetchError::Network(format!("offline: {url}")))
        }
    }
    let details = reader(Arc::new(Offline));
    let repository = RepositoryLocation {
        host: "github.com".to_owned(),
        project: "o/r".to_owned(),
        url: "https://github.com/o/r.git".to_owned(),
        directory: String::new(),
    };
    let error = details
        .read(
            &location(None, RepositorySource::Location(repository)),
            &["en".to_owned()],
            false,
            None,
        )
        .await
        .expect_err("offline");
    assert_eq!(error.reason, DetailFailureReason::Network);
}

#[tokio::test]
async fn caches_reads_and_shares_concurrent_ones() {
    let clock = DetailFakeClock::new(0);
    let files = Arc::new(DetailMemory::new("npm:a@1", &[("README.md", "# A")]));
    let reads = Arc::clone(&files.reads);
    let details = reader(MapFetch::new(&[])).with_clock(clock.clone());
    let location = location(Some(files), RepositorySource::None);
    let languages = vec!["en".to_owned()];
    let (first, second) = tokio::join!(
        details.read(&location, &languages, false, None),
        details.read(&location, &languages, false, None)
    );
    assert_eq!(first.expect("first"), second.expect("second"));
    assert_eq!(
        reads
            .lock()
            .expect("reads")
            .iter()
            .filter(|path| *path == "README.md")
            .count(),
        1
    );
    details
        .read(&location, &["en".to_owned()], false, None)
        .await
        .expect("cached");
    assert_eq!(
        reads
            .lock()
            .expect("reads")
            .iter()
            .filter(|path| *path == "README.md")
            .count(),
        1
    );
    clock.advance(60_001);
    details
        .read(&location, &["en".to_owned()], false, None)
        .await
        .expect("expired");
    assert_eq!(
        reads
            .lock()
            .expect("reads")
            .iter()
            .filter(|path| *path == "README.md")
            .count(),
        2
    );
    details
        .read(&location, &["en".to_owned()], true, None)
        .await
        .expect("refresh");
    assert_eq!(
        reads
            .lock()
            .expect("reads")
            .iter()
            .filter(|path| *path == "README.md")
            .count(),
        3
    );
}

#[tokio::test]
async fn resolves_images_beside_a_read_document() {
    let files = Arc::new(DetailMemory::new(
        "npm:a@1",
        &[("README.md", "# A"), ("img/a.png", "png-bytes")],
    ));
    let details = reader(MapFetch::new(&[]));
    let read = details
        .read(
            &location(Some(files), RepositorySource::None),
            &["en".to_owned()],
            false,
            None,
        )
        .await
        .expect("read");
    let PluginDetail::Found { document, .. } = read else {
        panic!("expected found");
    };
    let image = details
        .image(&document, "img/a.png", None)
        .await
        .expect("image")
        .expect("present");
    assert_eq!(image.bytes, b"png-bytes");
    assert_eq!(image.media_type, "image/png");
    assert!(
        details
            .image("unknown", "img/a.png", None)
            .await
            .expect("unknown")
            .is_none()
    );
    assert!(
        details
            .image(&document, "../secret.png", None)
            .await
            .expect("bad")
            .is_none()
    );
}

use crate::detail::{DetailSourceOptions, detail_location};
use dsh_plugin_market_index::MarketPlugin;

fn detail_plugin(repository: serde_json::Value, source: serde_json::Value) -> MarketPlugin {
    let mut plugin = json!({
        "name": "pkg",
        "versions": [{"version": "1.0.0", "publishTimestamp": 1, "source": source}],
    });
    if !repository.is_null() {
        plugin["repository"] = repository;
    }
    let document = json!({
        "format": 1,
        "title": "Market",
        "plugins": [plugin],
    });
    parse_market_index(&document, "https://market.example/index.json")
        .expect("index")
        .plugins
        .remove(0)
}

fn source_options() -> DetailSourceOptions {
    DetailSourceOptions {
        repository: detail_options(MapFetch::new(&[])),
        npm_sources: dsh_plugin_detail::default_npm_sources(),
        preferred_npm_sources: Vec::new(),
    }
}

#[test]
fn locates_git_sources_and_drops_a_repository_that_is_the_source() {
    let commit = "b".repeat(40);
    let plugin = detail_plugin(
        json!({"url": "https://github.com/o/r", "directory": "pkg"}),
        json!({"type": "git", "url": "https://github.com/o/r", "commit": commit, "path": "pkg"}),
    );
    let version = &plugin.versions[0];
    let location = detail_location(&plugin, version, &source_options());
    assert_eq!(location.dir, "pkg");
    assert_eq!(location.repository, RepositorySource::None);
    assert_eq!(
        location.files.expect("files").key(),
        format!("git:https://github.com/o/r.git#{commit}")
    );

    let plugin = detail_plugin(
        json!({"url": "https://github.com/o/mono", "directory": "other"}),
        json!({"type": "git", "url": "https://github.com/o/r", "commit": "c".repeat(40), "path": "pkg"}),
    );
    let location = detail_location(&plugin, &plugin.versions[0], &source_options());
    assert_eq!(
        location.repository,
        RepositorySource::Location(RepositoryLocation {
            host: "github.com".to_owned(),
            project: "o/mono".to_owned(),
            url: "https://github.com/o/mono.git".to_owned(),
            directory: "other".to_owned(),
        })
    );
    assert_eq!(location.dir, "pkg");

    let plugin = detail_plugin(
        json!({"url": "https://github.com/o/mono", "directory": "other"}),
        json!({"type": "git", "url": "https://example.com/a/b", "commit": "d".repeat(40)}),
    );
    let location = detail_location(&plugin, &plugin.versions[0], &source_options());
    assert!(location.files.is_some());
    assert!(matches!(location.repository, RepositorySource::Location(_)));
}

#[test]
fn locates_public_and_private_npm_sources() {
    let plugin = detail_plugin(
        json!({"url": "https://github.com/o/npm"}),
        json!({"type": "npm"}),
    );
    let location = detail_location(&plugin, &plugin.versions[0], &source_options());
    assert_eq!(
        location.files.as_ref().expect("files").key(),
        "npm:pkg@1.0.0"
    );
    assert!(matches!(location.repository, RepositorySource::Location(_)));

    let plugin = detail_plugin(
        json!({"url": "https://github.com/o/npm"}),
        json!({"type": "npm", "registry": "https://npm.corp.example/"}),
    );
    let location = detail_location(&plugin, &plugin.versions[0], &source_options());
    assert!(location.files.is_none());
    assert!(matches!(location.repository, RepositorySource::Location(_)));

    let plugin = detail_plugin(json!(null), json!({"type": "npm"}));
    let location = detail_location(&plugin, &plugin.versions[0], &source_options());
    assert_eq!(location.repository, RepositorySource::Manifest);
}

use crate::service::DetailContext;

fn detail_reader(options: RepositoryFileOptions) -> Arc<DetailReader> {
    Arc::new(DetailReader::new(
        DetailLimits {
            max_document_bytes: 100,
            max_image_bytes: 10,
            ttl_ms: 60_000,
        },
        options,
    ))
}

fn npm_index() -> Vec<u8> {
    json!({
        "format": 1,
        "title": "Market",
        "plugins": [{
            "name": "pkg",
            "versions": [{"version": "1.0.0", "publishTimestamp": 1, "source": {"type": "npm"}}],
        }],
    })
    .to_string()
    .into_bytes()
}

fn detail_market(fetch_body: Vec<u8>, repository: RepositoryFileOptions) -> PluginMarket {
    let fetcher = FakeFetcher::with(INDEX_URL, fetch_body);
    let reader = detail_reader(repository.clone());
    let sources = DetailSourceOptions {
        repository,
        npm_sources: dsh_plugin_detail::default_npm_sources(),
        preferred_npm_sources: Vec::new(),
    };
    market(fetcher, FakeClock::at(1), &[INDEX_URL]).with_detail(DetailContext { reader, sources })
}

#[tokio::test]
async fn reads_entry_details_from_public_npm_cdns() {
    let fetcher = MapFetch::new(&[("https://cdn.jsdelivr.net/npm/pkg@1.0.0/README.md", "# Npm")]);
    let repository = RepositoryFileOptions {
        gitlab_hosts: Vec::new(),
        fetcher,
        timeout_ms: 1_000,
        cache: Arc::new(PublicCache),
    };
    let market = detail_market(npm_index(), repository);
    let detail = market
        .read_entry_detail(INDEX_URL, "pkg", "1.0.0", "en", false, &[])
        .await
        .expect("detail");
    assert!(matches!(
        detail,
        PluginDetail::Found { origin: PluginDetailOrigin::Readme, ref markdown, .. } if markdown == "# Npm"
    ));
}

#[tokio::test]
async fn reads_detail_images_by_document_id() {
    let fetcher = MapFetch::new(&[
        ("https://cdn.jsdelivr.net/npm/pkg@1.0.0/README.md", "# Npm"),
        ("https://cdn.jsdelivr.net/npm/pkg@1.0.0/img/a.png", "png"),
    ]);
    let repository = RepositoryFileOptions {
        gitlab_hosts: Vec::new(),
        fetcher,
        timeout_ms: 1_000,
        cache: Arc::new(PublicCache),
    };
    let market = detail_market(npm_index(), repository);
    let detail = market
        .read_entry_detail(INDEX_URL, "pkg", "1.0.0", "en", false, &[])
        .await
        .expect("detail");
    let PluginDetail::Found { document, .. } = detail else {
        panic!("expected a document");
    };
    let image = market
        .detail_image(&document, "img/a.png")
        .await
        .expect("image")
        .expect("found");
    assert_eq!(image.bytes, b"png");
    assert_eq!(image.media_type, "image/png");
    assert!(
        market
            .detail_image(&document, "../secret.png")
            .await
            .expect("traversal")
            .is_none()
    );
    assert!(
        market
            .detail_image("missing-document", "img/a.png")
            .await
            .expect("unknown")
            .is_none()
    );
}

#[tokio::test]
async fn refuses_unknown_entries_languages_and_unmounted_details() {
    let market = market(
        FakeFetcher::with(INDEX_URL, npm_index()),
        FakeClock::at(1),
        &[INDEX_URL],
    );
    let unknown = market
        .read_entry_detail(INDEX_URL, "missing", "1.0.0", "en", false, &[])
        .await
        .expect_err("unknown")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(unknown.code(), "plugin-market/unknown-plugin");
    let version = market
        .read_entry_detail(INDEX_URL, "pkg", "9.9.9", "en", false, &[])
        .await
        .expect_err("version")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(version.code(), "plugin-market/unknown-plugin");
    let language = market
        .read_entry_detail(INDEX_URL, "pkg", "1.0.0", "../en", false, &[])
        .await
        .expect_err("language")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(language.code(), "plugin-market/invalid-query");
    assert_eq!(language.details()["field"], json!("language"));
    let unavailable = market
        .read_entry_detail(INDEX_URL, "pkg", "1.0.0", "en", false, &[])
        .await
        .expect_err("unmounted")
        .remote()
        .expect("remote")
        .clone();
    assert_eq!(unavailable.code(), "plugin-market/detail-unavailable");
}
