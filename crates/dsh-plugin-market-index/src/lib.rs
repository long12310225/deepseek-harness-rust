//! Plugin market index format 1: JSON validation, relative icon resolution,
//! install arguments, and Git index source address syntax.
//!
//! Ports `@deepseek-ai/dsh-plugin-market-index`
//! (`packages/util/plugin-market-index`).

#![forbid(unsafe_code)]

mod error;
mod parse;
mod source;
mod types;

pub use error::{MarketIndexError, MarketSourceError};
pub use parse::{MAX_INLINE_ICON_BYTES, market_install_target, parse_market_index};
pub use source::{
    git_market_index_source, is_git_market_index_source_address, parse_git_market_index_source,
};
pub use types::*;

#[cfg(test)]
mod tests;
