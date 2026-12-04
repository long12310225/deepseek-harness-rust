//! Plugin market filtering, fuzzy text matching, ordering, and paging over one
//! validated format-1 index.
//!
//! Ports `packages/boot/plugin-market/src/search.ts`, the query half of its
//! `types.ts`, and the listing annotations from `index.ts`.

#![forbid(unsafe_code)]

pub use dsh_plugin_detail::NpmFileSource;

mod detail;
mod http;
mod listing;
mod query;
mod repository_cache;
mod search;
mod service;
mod source;
mod tool;

pub use detail::{
    DetailClock, DetailLimits, DetailLocation, DetailReader, DetailSourceOptions, PluginDetail,
    PluginDetailOrigin, RepositoryLocation, RepositorySource, SystemDetailClock, detail_location,
    manifest_repository, repository_of,
};
pub use http::HttpMarketFetcher;
pub use listing::{
    InstalledBundle, MarketCompatibility, MarketInstallation, MarketInstallationStatus,
    MarketListingEntry, MarketListingVersion, listing_of,
};
pub use query::{MarketQuery, MarketSort, SortDirection};
pub use repository_cache::{GitRepositoryCache, GitRepositoryCacheOptions};
pub use search::{MarketPage, MarketSearch, search_terms};
pub use service::{
    Clock, DetailContext, MAX_LIMIT, MarketConfig, MarketError, MarketFetcher, MarketIndexSummary,
    MarketSearchResult, PluginMarket, ProfileFacts, StaticProfile, SystemClock,
};
pub use source::{
    MarketIndexSource, MarketRemoteError, index_sources, normalize_index_list, normalize_index_url,
};
pub use tool::{
    DEFAULT_LIMIT, MAX_TEXT, MarketTool, MarketToolAction, MarketToolArgs, MarketToolError,
    PLUGIN_MARKET_ERROR_CODES, english, execute, iso_timestamp,
};

#[cfg(test)]
mod tests;
