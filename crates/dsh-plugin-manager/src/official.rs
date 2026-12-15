//! Official bundle and plugin name tables.
//!
//! Ports the name-only data of the pinned oracle's
//! `packages/util/official-bundles`: the on-demand catalog, connector catalog,
//! shipped optional bundles, protected/hidden/desktop-only sets, and the
//! extension/More/experimental presentation orders. Localized display metadata
//! and icons are a later unit; this module keeps the host's list membership and
//! official flags correct.

use crate::listing::{BundleMeta, ListingContext};
use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogEntry {
    package_name: String,
    meta: BundleMeta,
}

fn catalog_entries() -> &'static [CatalogEntry] {
    static ENTRIES: OnceLock<Vec<CatalogEntry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        serde_json::from_str(include_str!("../assets/official-catalog.json"))
            .expect("the embedded official catalog is valid JSON")
    })
}

/// Static display metadata for one official catalog package.
#[must_use]
pub fn catalog_meta(name: &str) -> Option<&'static BundleMeta> {
    catalog_entries()
        .iter()
        .find(|entry| entry.package_name == name)
        .map(|entry| &entry.meta)
}

/// Public DSH release members available through the ordinary on-demand bundle
/// installer.
pub const ON_DEMAND_BUNDLES: [&str; 2] = [
    "@deepseek-ai/dsh-subagent-claude-code",
    "@deepseek-ai/dsh-subagent-codex",
];

/// Public DSH release member connectors installed separately; the installation
/// does not ship them.
pub const CONNECTOR_BUNDLES: [&str; 7] = [
    "@deepseek-ai/dsh-feishu",
    "@deepseek-ai/dsh-wecom",
    "@deepseek-ai/dsh-dingtalk",
    "@deepseek-ai/dsh-tencent-meeting",
    "@deepseek-ai/dsh-notion",
    "@deepseek-ai/dsh-tencent-docs",
    "@deepseek-ai/dsh-linear",
];

/// Bundles the installation ships switched off and the plugin manager offers.
pub const OPTIONAL_BUNDLES: [&str; 19] = [
    "@deepseek-ai/dsh-timeline",
    "@deepseek-ai/dsh-office-frame-forwarding-bundle",
    "@deepseek-ai/dsh-experimental-session-search",
    "@deepseek-ai/dsh-experimental-ralph-bundle",
    "@deepseek-ai/dsh-experimental-terminal-bundle",
    "@deepseek-ai/dsh-experimental-badge-skill-bundle",
    "@deepseek-ai/dsh-experimental-session-titles-bundle",
    "@deepseek-ai/dsh-experimental-voice-input-bundle",
    "@deepseek-ai/dsh-read-aloud-bundle",
    "@deepseek-ai/dsh-experimental-cot-translation-bundle",
    "@deepseek-ai/dsh-experimental-auto-review",
    "@deepseek-ai/dsh-experimental-inspector-profile",
    "@deepseek-ai/dsh-experimental-liveshare",
    "@deepseek-ai/dsh-experimental-plugin-market-bundle",
    "@deepseek-ai/dsh-experimental-tool-worktree",
    "@deepseek-ai/dsh-experimental-forge-bundle",
    "@deepseek-ai/dsh-session-auto-resume",
    "@deepseek-ai/dsh-client-ui-connectors",
    "@deepseek-ai/dsh-client-ui-exec-host",
];

/// Plugin packages the plugin manager refuses to disable or remove.
pub const PROTECTED_PLUGINS: [&str; 16] = [
    "@deepseek-ai/dsh-plugin-manager",
    "@deepseek-ai/cordis-plugin-loader",
    "@deepseek-ai/cordis-plugin-include",
    "@deepseek-ai/dsh-api-gateway",
    "@deepseek-ai/dsh-host-webserver",
    "@deepseek-ai/dsh-client-modules",
    "@deepseek-ai/dsh-client-ui-plugin-manager",
    "@deepseek-ai/dsh-host-plugin-inventory",
    "@deepseek-ai/dsh-typert-registry",
    "@deepseek-ai/dsh-api-remotes",
    "@deepseek-ai/dsh-api-remote-access",
    "@deepseek-ai/cordis-plugin-timer",
    "@deepseek-ai/dsh-client-connection",
    "@deepseek-ai/dsh-host-frontend-static",
    "@deepseek-ai/dsh-tools",
    "@deepseek-ai/dsh-hmr",
];

/// Built-in profile bundles and worktree/exec-host entries with no plugin-manager page.
pub const HIDDEN_BUNDLES: [&str; 11] = [
    "@deepseek-ai/dsh-base",
    "@deepseek-ai/dsh-web-app",
    "@deepseek-ai/dsh-desktop-host",
    "@deepseek-ai/dsh-headless",
    "@deepseek-ai/dsh-sdk-app",
    "@deepseek-ai/dsh-sdk-preset",
    "@deepseek-ai/dsh-acp-app",
    "@deepseek-ai/dsh-sdk-minimal",
    "@deepseek-ai/dsh-cua-mcp",
    "@deepseek-ai/dsh-experimental-tool-worktree",
    "@deepseek-ai/dsh-client-ui-exec-host",
];

/// Bundles whose cards and details require the Desktop renderer.
pub const DESKTOP_ONLY_BUNDLES: [&str; 1] = ["@deepseek-ai/dsh-office-frame-forwarding-bundle"];

/// Optional bundles ranked first on the main list, in order.
pub const EXTENSION_BUNDLES: [&str; 4] = [
    "@deepseek-ai/dsh-experimental-voice-input-bundle",
    "@deepseek-ai/dsh-read-aloud-bundle",
    "@deepseek-ai/dsh-experimental-plugin-market-bundle",
    "@deepseek-ai/dsh-experimental-auto-review",
];

/// Optional bundles that the main list leaves out until enabled, in order.
pub const MORE_BUNDLES: [&str; 12] = [
    "@deepseek-ai/dsh-experimental-inspector-profile",
    "@deepseek-ai/dsh-timeline",
    "@deepseek-ai/dsh-experimental-terminal-bundle",
    "@deepseek-ai/dsh-experimental-cot-translation-bundle",
    "@deepseek-ai/dsh-experimental-session-search",
    "@deepseek-ai/dsh-experimental-session-titles-bundle",
    "@deepseek-ai/dsh-experimental-badge-skill-bundle",
    "@deepseek-ai/dsh-experimental-ralph-bundle",
    "@deepseek-ai/dsh-office-frame-forwarding-bundle",
    "@deepseek-ai/dsh-session-auto-resume",
    "@deepseek-ai/dsh-subagent-codex",
    "@deepseek-ai/dsh-subagent-claude-code",
];

/// Official bundles the plugin manager marks with the Experimental badge.
pub const EXPERIMENTAL_BUNDLES: [&str; 19] = [
    "@deepseek-ai/dsh-timeline",
    "@deepseek-ai/dsh-experimental-terminal-bundle",
    "@deepseek-ai/dsh-experimental-voice-input-bundle",
    "@deepseek-ai/dsh-read-aloud-bundle",
    "@deepseek-ai/dsh-experimental-auto-review",
    "@deepseek-ai/dsh-experimental-inspector-profile",
    "@deepseek-ai/dsh-experimental-forge-bundle",
    "@deepseek-ai/dsh-experimental-tool-worktree",
    "@deepseek-ai/dsh-experimental-cot-translation-bundle",
    "@deepseek-ai/dsh-experimental-session-search",
    "@deepseek-ai/dsh-experimental-session-titles-bundle",
    "@deepseek-ai/dsh-experimental-badge-skill-bundle",
    "@deepseek-ai/dsh-experimental-ralph-bundle",
    "@deepseek-ai/dsh-experimental-plugin-market-bundle",
    "@deepseek-ai/dsh-experimental-liveshare",
    "@deepseek-ai/dsh-session-auto-resume",
    "@deepseek-ai/dsh-client-ui-connectors",
    "@deepseek-ai/dsh-client-ui-exec-host",
    "@deepseek-ai/dsh-office-frame-forwarding-bundle",
];

/// The bundle list a `dsh plugin` init uses for a name with no shipped template.
pub const DEFAULT_PROFILE_BUNDLES: [&str; 1] = ["@deepseek-ai/dsh-base"];

/// Official on-demand and connector names, in list order.
#[must_use]
pub fn catalog_names() -> Vec<String> {
    ON_DEMAND_BUNDLES
        .iter()
        .chain(CONNECTOR_BUNDLES.iter())
        .map(|name| (*name).to_owned())
        .collect()
}

/// The listing inputs the official installation owns beyond the profile.
#[must_use]
pub fn listing_context() -> ListingContext {
    ListingContext {
        installation: OPTIONAL_BUNDLES
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
        optional: OPTIONAL_BUNDLES
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
        catalog: catalog_names(),
        protected: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::{ProfileSnapshot, list_bundles};
    use std::collections::BTreeSet;

    fn unique(names: &[&str], label: &str) {
        let set: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(set.len(), names.len(), "{label} has a duplicate");
    }

    #[test]
    fn name_tables_are_unique() {
        unique(&ON_DEMAND_BUNDLES, "on-demand");
        unique(&CONNECTOR_BUNDLES, "connectors");
        unique(&OPTIONAL_BUNDLES, "optional");
        unique(&PROTECTED_PLUGINS, "protected");
        unique(&HIDDEN_BUNDLES, "hidden");
        unique(&EXTENSION_BUNDLES, "extension");
        unique(&MORE_BUNDLES, "more");
        unique(&EXPERIMENTAL_BUNDLES, "experimental");
    }

    #[test]
    fn listing_marks_shipped_optional_and_offered_catalog_rows() {
        let rows = list_bundles(&ProfileSnapshot::default(), &listing_context());
        let by_name = |name: &str| rows.iter().find(|row| row.name == name).expect(name);
        let optional = by_name(OPTIONAL_BUNDLES[0]);
        assert!(optional.official);
        assert!(optional.optional);
        assert_eq!(optional.availability, "installation");
        let offered = by_name(ON_DEMAND_BUNDLES[0]);
        assert!(offered.official);
        assert!(!offered.optional);
        assert_eq!(offered.availability, "missing");
        let meta = offered.meta.as_ref().expect("catalog metadata");
        assert!(meta.title.get("en").is_some_and(|title| !title.is_empty()));
        assert!(
            meta.icon
                .as_deref()
                .is_some_and(|icon| icon.starts_with("data:image/"))
        );
        assert!(optional.meta.is_none());
        assert!(by_name(CONNECTOR_BUNDLES[0]).official);
        assert_eq!(
            rows.len(),
            OPTIONAL_BUNDLES.len() + ON_DEMAND_BUNDLES.len() + CONNECTOR_BUNDLES.len()
        );
    }
}
