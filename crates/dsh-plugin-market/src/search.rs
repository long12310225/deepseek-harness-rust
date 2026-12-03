//! Filtering, fuzzy text matching, ordering, and paging of one validated
//! index's plugins.
//!
//! Ports `packages/boot/plugin-market/src/search.ts`. Matching keeps the
//! oracle's term model: NFKC/lowercase folding (this port lowercases; it does
//! not yet normalize compatibility forms), CJK runs yield overlapping pairs and
//! their last character, every query term must match some field, prefix and
//! edit-distance matching apply, and ties keep index order.
//!
//! Relevance ordering is a documented approximation: the oracle delegates
//! scoring to MiniSearch's BM25-like engine, while this port sums each query
//! term's best field weight (name/title 3, keywords 2, description/author/
//! taxonomy 1). Membership and the non-relevance orders are exact.

use crate::query::{MarketQuery, MarketSort, SortDirection};
use dsh_plugin_market_index::{LocalizedText, MarketIndex, MarketPlugin};
use std::collections::HashMap;

/// One page of matching plugins plus the total before paging.
#[derive(Clone, Debug, PartialEq)]
pub struct MarketPage<'a> {
    /// Matching plugins in result order.
    pub entries: Vec<&'a MarketPlugin>,
    /// Number of matching plugins before paging.
    pub total: usize,
    /// Offset of the next page, or `None` at the end.
    pub next_offset: Option<usize>,
}

/// Matches queries against one index.
pub struct MarketSearch<'a> {
    index: &'a MarketIndex,
}

impl<'a> MarketSearch<'a> {
    /// Search the given validated index.
    #[must_use]
    pub fn new(index: &'a MarketIndex) -> Self {
        Self { index }
    }

    /// Select and order the plugins matching a query, then page them.
    #[must_use]
    pub fn select(&self, query: &MarketQuery) -> MarketPage<'a> {
        let text = query.text.as_deref().unwrap_or_default();
        let terms = search_terms(text);
        let mut scores: HashMap<usize, f64> = HashMap::new();
        let mut positions: Vec<usize> = self
            .index
            .plugins
            .iter()
            .enumerate()
            .filter(|(_, plugin)| {
                (query.category.is_none() || plugin.metadata.category == query.category)
                    && query
                        .labels
                        .iter()
                        .all(|label| plugin.metadata.labels.contains(label))
            })
            .filter(|(position, plugin)| {
                if terms.is_empty() {
                    return true;
                }
                let document = Document::new(self.index, plugin);
                let score = score(&terms, &document);
                if let Some(score) = score {
                    scores.insert(*position, score);
                    true
                } else {
                    false
                }
            })
            .map(|(position, _)| position)
            .collect();
        positions = self.order(positions, &query.sort, &scores);
        let total = positions.len();
        let start = query.offset.min(total);
        let end = start.saturating_add(query.limit).min(total);
        let entries = positions[start..end]
            .iter()
            .map(|position| &self.index.plugins[*position])
            .collect();
        MarketPage {
            entries,
            total,
            next_offset: (end < total).then_some(end),
        }
    }

    fn order(
        &self,
        positions: Vec<usize>,
        sort: &MarketSort,
        scores: &HashMap<usize, f64>,
    ) -> Vec<usize> {
        let mut positions = positions;
        match sort {
            MarketSort::Index => {}
            MarketSort::Relevance => positions.sort_by(|left, right| {
                let left_score = scores.get(left).copied().unwrap_or(0.0);
                let right_score = scores.get(right).copied().unwrap_or(0.0);
                right_score
                    .partial_cmp(&left_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| left.cmp(right))
            }),
            MarketSort::Published { direction } => {
                let sign = direction_sign(*direction);
                positions.sort_by(|left_position, right_position| {
                    let left = latest_publish(&self.index.plugins[*left_position]);
                    let right = latest_publish(&self.index.plugins[*right_position]);
                    compare_values(left, right, sign)
                        .then_with(|| left_position.cmp(right_position))
                });
            }
            MarketSort::Key { id, direction } => {
                let sign = direction_sign(*direction);
                positions.sort_by(|left_position, right_position| {
                    let left = self.index.plugins[*left_position]
                        .metadata
                        .sort_keys
                        .get(id)
                        .copied();
                    let right = self.index.plugins[*right_position]
                        .metadata
                        .sort_keys
                        .get(id)
                        .copied();
                    compare_values(left, right, sign)
                        .then_with(|| left_position.cmp(right_position))
                });
            }
        }
        positions
    }
}

fn direction_sign(direction: SortDirection) -> f64 {
    match direction {
        SortDirection::Asc => 1.0,
        SortDirection::Desc => -1.0,
    }
}

/// Undefined values follow defined ones in either direction.
fn compare_values(left: Option<f64>, right: Option<f64>, sign: f64) -> std::cmp::Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left
            .partial_cmp(&right)
            .map(|ordering| match sign {
                1.0 => ordering,
                _ => ordering.reverse(),
            })
            .unwrap_or(std::cmp::Ordering::Equal),
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
    }
}

fn latest_publish(plugin: &MarketPlugin) -> Option<f64> {
    plugin
        .versions
        .iter()
        .map(|version| version.publish_timestamp as f64)
        .reduce(f64::max)
}

struct Document {
    name: Vec<String>,
    title: Vec<String>,
    keywords: Vec<String>,
    description: Vec<String>,
    author: Vec<String>,
    taxonomy: Vec<String>,
}

impl Document {
    fn new(index: &MarketIndex, plugin: &MarketPlugin) -> Self {
        let variants = |text: &Option<LocalizedText>| {
            text.as_ref()
                .map(|text| search_terms(&text.variants().join("\n")))
                .unwrap_or_default()
        };
        let mut taxonomy = String::new();
        if let Some(category) = &plugin.metadata.category
            && let Some(declaration) = index.metadata.categories.get(category)
        {
            push_variants(&mut taxonomy, &declaration.title);
        }
        for label in &plugin.metadata.labels {
            if let Some(declaration) = index.metadata.labels.get(label) {
                push_variants(&mut taxonomy, &declaration.title);
            }
        }
        Self {
            name: search_terms(&plugin.name),
            title: variants(&plugin.title),
            keywords: search_terms(&plugin.metadata.keywords.join("\n")),
            description: variants(&plugin.description),
            author: search_terms(plugin.author.as_deref().unwrap_or_default()),
            taxonomy: search_terms(&taxonomy),
        }
    }
}

fn push_variants(output: &mut String, text: &LocalizedText) {
    for variant in text.variants() {
        output.push_str(variant);
        output.push('\n');
    }
}

/// The best field weight for one query term, or `None` when no field matches.
fn best_weight(term: &str, document: &Document) -> Option<f64> {
    let mut best: Option<f64> = None;
    for (weight, terms) in [
        (3.0, &document.name),
        (3.0, &document.title),
        (2.0, &document.keywords),
        (1.0, &document.description),
        (1.0, &document.author),
        (1.0, &document.taxonomy),
    ] {
        if terms.iter().any(|field| term_matches(term, field)) {
            best = Some(best.map_or(weight, |current| current.max(weight)));
        }
    }
    best
}

fn score(terms: &[String], document: &Document) -> Option<f64> {
    let mut total = 0.0;
    for term in terms {
        total += best_weight(term, document)?;
    }
    Some(total)
}

fn term_matches(term: &str, field: &str) -> bool {
    if field.starts_with(term) {
        return true;
    }
    let length = term.chars().count();
    if length >= 4 {
        let threshold = ((length as f64 * 0.2).round() as usize).min(2);
        return levenshtein(term, field) <= threshold;
    }
    false
}

fn levenshtein(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    if left.is_empty() {
        return right.len();
    }
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let cost = usize::from(left_char != right_char);
            current[column + 1] = (previous[column + 1] + 1)
                .min(current[column] + 1)
                .min(previous[column] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

/// Split text into search terms: a CJK run yields its overlapping character
/// pairs and its last character; any other alphanumeric run stays whole.
#[must_use]
pub fn search_terms(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut run = String::new();
    let mut cjk_run = false;
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let character = chars[index];
        let class = if is_cjk(character) {
            Some(true)
        } else if character.is_alphanumeric() {
            Some(false)
        } else {
            None
        };
        match class {
            Some(true) => {
                if !cjk_run && !run.is_empty() {
                    terms.push(std::mem::take(&mut run));
                }
                cjk_run = true;
                run.push(character);
            }
            Some(false) => {
                if cjk_run {
                    push_cjk_terms(&mut terms, &run);
                    run.clear();
                }
                cjk_run = false;
                run.push(character);
            }
            None => {
                if cjk_run {
                    push_cjk_terms(&mut terms, &run);
                } else if !run.is_empty() {
                    terms.push(std::mem::take(&mut run));
                }
                run.clear();
                cjk_run = false;
            }
        }
        index += 1;
    }
    if !run.is_empty() {
        if cjk_run {
            push_cjk_terms(&mut terms, &run);
        } else {
            terms.push(run);
        }
    }
    terms
}

fn push_cjk_terms(terms: &mut Vec<String>, run: &str) {
    let chars: Vec<char> = run.chars().collect();
    if chars.len() == 1 {
        terms.push(run.to_owned());
        return;
    }
    for pair in chars.windows(2) {
        terms.push(pair.iter().collect());
    }
    if let Some(last) = chars.last() {
        terms.push(last.to_string());
    }
}

fn is_cjk(character: char) -> bool {
    let code = character as u32;
    matches!(
        code,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0xAC00..=0xD7AF
            | 0x1100..=0x11FF
            | 0x3130..=0x318F
    )
}
