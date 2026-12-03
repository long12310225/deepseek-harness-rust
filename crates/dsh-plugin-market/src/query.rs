//! `MarketQuery` and `MarketSort` from the plugin market Remote namespace.
//!
//! Ports the query half of `packages/boot/plugin-market/src/types.ts`.

use serde::{Deserialize, Serialize};

/// Direction of a non-relevance order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortDirection {
    /// Ascending.
    Asc,
    /// Descending.
    Desc,
}

/// Order of search results; ties keep index order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MarketSort {
    /// Publisher order.
    Index,
    /// Text match, best first; index order without text.
    Relevance,
    /// Each plugin's latest publish time.
    Published {
        /// Direction.
        direction: SortDirection,
    },
    /// A declared sort key; plugins without a value follow all others.
    Key {
        /// Declared sort-key id.
        id: String,
        /// Direction.
        direction: SortDirection,
    },
}

/// One page request over one index; an undeclared id matches no plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketQuery {
    /// Fuzzy text matched against name, author, keywords, and localized text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Category id the plugin must have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Label ids the plugin must all have.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Result order.
    pub sort: MarketSort,
    /// Number of matching plugins to skip.
    pub offset: usize,
    /// Largest number of plugins returned.
    pub limit: usize,
}
