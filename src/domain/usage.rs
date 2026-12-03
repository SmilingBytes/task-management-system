//! Token counts and the cost estimate derived from them.
//!
//! Four kinds of token are tracked because providers price them differently:
//! plain input, output, cache writes and cache reads. Cost is always
//! `tokens x price table`; a model without a price yields no cost rather
//! than a guess.

use std::collections::BTreeMap;
use std::ops::{Add, AddAssign};

use serde::{Deserialize, Serialize};

/// Tokens used, split by how they are billed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenCounts {
    /// Uncached input tokens.
    pub input: u64,
    pub output: u64,
    /// Input tokens written to the prompt cache with the short (5-minute) lifetime.
    pub cache_write: u64,
    /// Input tokens written to the prompt cache with the 1-hour lifetime,
    /// which providers bill at a higher rate.
    #[serde(default)]
    pub cache_write_1h: u64,
    /// Input tokens served from the prompt cache.
    pub cache_read: u64,
}

impl TokenCounts {
    /// Tokens sent as the prompt: everything but the output.
    pub fn prompt(&self) -> u64 {
        self.input + self.cache_write + self.cache_write_1h + self.cache_read
    }

    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_write + self.cache_write_1h + self.cache_read
    }

    pub fn is_zero(&self) -> bool {
        self.total() == 0
    }
}

impl Add for TokenCounts {
    type Output = TokenCounts;
    fn add(self, o: TokenCounts) -> TokenCounts {
        TokenCounts {
            input: self.input + o.input,
            output: self.output + o.output,
            cache_write: self.cache_write + o.cache_write,
            cache_write_1h: self.cache_write_1h + o.cache_write_1h,
            cache_read: self.cache_read + o.cache_read,
        }
    }
}

impl AddAssign for TokenCounts {
    fn add_assign(&mut self, o: TokenCounts) {
        *self = *self + o;
    }
}

/// Price of one model in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    /// Defaults to the input price when the provider has no cache pricing.
    #[serde(default)]
    pub cache_write: Option<f64>,
    /// Defaults to the 5-minute cache write price.
    #[serde(default)]
    pub cache_write_1h: Option<f64>,
    #[serde(default)]
    pub cache_read: Option<f64>,
    /// Tokens the model can hold in its context; [`DEFAULT_CONTEXT_WINDOW`] when unset.
    #[serde(default)]
    pub context_window: Option<u64>,
}

/// Context window assumed for a model whose price entry names none.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;

impl Price {
    /// Estimated cost in dollars.
    pub fn cost(&self, t: &TokenCounts) -> f64 {
        let per = |tokens: u64, price: f64| tokens as f64 * price / 1_000_000.0;
        per(t.input, self.input)
            + per(t.output, self.output)
            + per(t.cache_write, self.cache_write.unwrap_or(self.input))
            + per(t.cache_write_1h, self.cache_write_1h.or(self.cache_write).unwrap_or(self.input))
            + per(t.cache_read, self.cache_read.unwrap_or(self.input))
    }
}

/// Finds the price for a model: an exact key first, then the longest key
/// ending in `*` whose prefix matches.
pub fn price_for<'a>(pricing: &'a BTreeMap<String, Price>, model: &str) -> Option<&'a Price> {
    if let Some(p) = pricing.get(model) {
        return Some(p);
    }
    pricing
        .iter()
        .filter_map(|(k, p)| k.strip_suffix('*').filter(|pre| model.starts_with(pre)).map(|pre| (pre.len(), p)))
        .max_by_key(|(len, _)| *len)
        .map(|(_, p)| p)
}

/// Usage of one agent session with one model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsageRow {
    pub session: String,
    pub model: String,
    pub tokens: TokenCounts,
    /// `None` when the model has no entry in the price table.
    pub cost: Option<f64>,
}

/// Usage of a whole task.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct UsageSummary {
    pub rows: Vec<UsageRow>,
    pub tokens: TokenCounts,
    /// Sum of the rows that have a price; `None` when none of them has.
    pub cost: Option<f64>,
    /// Models that used tokens but have no price, so `cost` leaves them out.
    pub unpriced: Vec<String>,
    /// How full each session's context was at its latest response, in percent.
    pub context: BTreeMap<String, u8>,
}

impl UsageSummary {
    /// Builds a summary from `(session, model, tokens)` totals.
    pub fn build(totals: Vec<(String, String, TokenCounts)>, pricing: &BTreeMap<String, Price>) -> Self {
        let mut sum = UsageSummary::default();
        for (session, model, tokens) in totals {
            let cost = price_for(pricing, &model).map(|p| p.cost(&tokens));
            match cost {
                Some(c) => sum.cost = Some(sum.cost.unwrap_or(0.0) + c),
                None if !tokens.is_zero() && !sum.unpriced.contains(&model) => sum.unpriced.push(model.clone()),
                None => {}
            }
            sum.tokens += tokens;
            sum.rows.push(UsageRow { session, model, tokens, cost });
        }
        sum
    }

    /// Fills `context` from each session's latest `(session, model, tokens)`:
    /// the prompt it sent over the model's context window.
    pub fn with_context(
        mut self,
        latest: Vec<(String, String, TokenCounts)>,
        pricing: &BTreeMap<String, Price>,
    ) -> Self {
        for (session, model, tokens) in latest {
            let window =
                price_for(pricing, &model).and_then(|p| p.context_window).unwrap_or(DEFAULT_CONTEXT_WINDOW).max(1);
            self.context.insert(session, (tokens.prompt() * 100 / window).min(100) as u8);
        }
        self
    }

    /// Whether every token in the total is covered by a price.
    pub fn is_complete(&self) -> bool {
        self.unpriced.is_empty()
    }
}

/// `1234567` → `1.23M`, `45200` → `45.2k`, `812` → `812`.
pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// `$0.0042` for small amounts, `$12.35` otherwise, `—` for unknown.
pub fn format_cost(cost: Option<f64>) -> String {
    match cost {
        None => "—".to_string(),
        Some(c) if c > 0.0 && c < 0.01 => format!("${c:.4}"),
        Some(c) => format!("${c:.2}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(input: u64, output: u64, cache_write: u64, cache_read: u64) -> TokenCounts {
        TokenCounts { input, output, cache_write, cache_read, cache_write_1h: 0 }
    }

    fn price() -> Price {
        Price {
            input: 3.0,
            output: 15.0,
            cache_write: Some(3.75),
            cache_write_1h: Some(6.0),
            cache_read: Some(0.30),
            context_window: None,
        }
    }

    #[test]
    fn context_is_the_latest_prompt_over_the_window() {
        let table = BTreeMap::from([("big".to_string(), Price { context_window: Some(1_000_000), ..price() })]);
        let latest = vec![
            ("a".into(), "big".into(), tokens(10_000, 99_999, 40_000, 200_000)),
            ("b".into(), "other".into(), tokens(50_000, 0, 0, 0)),
            ("c".into(), "other".into(), tokens(0, 0, 0, 300_000)),
        ];
        let s = UsageSummary::default().with_context(latest, &table);
        // Output does not count; a model without a window uses the default; overflow caps at 100.
        assert_eq!(s.context, BTreeMap::from([("a".into(), 25), ("b".into(), 25), ("c".into(), 100)]));
    }

    #[test]
    fn counts_add_up() {
        let mut a = tokens(1, 2, 3, 4);
        a += tokens(10, 20, 30, 40);
        assert_eq!(a, tokens(11, 22, 33, 44));
        assert_eq!(a.total(), 110);
        assert!(TokenCounts::default().is_zero());
        assert!(!a.is_zero());
    }

    #[test]
    fn cost_prices_each_kind_separately() {
        let t = tokens(1_000_000, 1_000_000, 1_000_000, 1_000_000);
        assert!((price().cost(&t) - (3.0 + 15.0 + 3.75 + 0.30)).abs() < 1e-9);
        // Cached reads are far cheaper than plain input.
        let cached = price().cost(&tokens(0, 0, 0, 2_000_000));
        let plain = price().cost(&tokens(2_000_000, 0, 0, 0));
        assert!((cached - 0.60).abs() < 1e-9 && (plain - 6.0).abs() < 1e-9);
    }

    #[test]
    fn one_hour_cache_writes_have_their_own_price() {
        let t = TokenCounts { cache_write_1h: 1_000_000, ..Default::default() };
        assert!((price().cost(&t) - 6.0).abs() < 1e-9);
        assert_eq!(t.total(), 1_000_000);
        // Without a 1-hour price the 5-minute price applies, then the input price.
        let p = Price { cache_write_1h: None, ..price() };
        assert!((p.cost(&t) - 3.75).abs() < 1e-9);
        let sum = t + t;
        assert_eq!(sum.cache_write_1h, 2_000_000);
    }

    #[test]
    fn cache_prices_default_to_input() {
        let p = Price {
            input: 2.0,
            output: 8.0,
            cache_write: None,
            cache_write_1h: None,
            cache_read: None,
            context_window: None,
        };
        assert!((p.cost(&tokens(0, 0, 500_000, 500_000)) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn price_lookup_prefers_exact_then_longest_prefix() {
        let mut table = BTreeMap::new();
        table.insert("claude-sonnet-*".to_string(), price());
        table.insert(
            "claude-*".to_string(),
            Price {
                input: 1.0,
                output: 1.0,
                cache_write: None,
                cache_write_1h: None,
                cache_read: None,
                context_window: None,
            },
        );
        table.insert(
            "exact".to_string(),
            Price {
                input: 9.0,
                output: 9.0,
                cache_write: None,
                cache_write_1h: None,
                cache_read: None,
                context_window: None,
            },
        );
        assert_eq!(price_for(&table, "exact").unwrap().input, 9.0);
        assert_eq!(price_for(&table, "claude-sonnet-4-5").unwrap().input, 3.0);
        assert_eq!(price_for(&table, "claude-haiku").unwrap().input, 1.0);
        assert!(price_for(&table, "gpt-x").is_none());
        assert!(price_for(&table, "exact-ish").is_none());
    }

    #[test]
    fn summary_totals_and_flags_unpriced_models() {
        let mut table = BTreeMap::new();
        table.insert("m1".to_string(), price());
        let s = UsageSummary::build(
            vec![
                ("a".into(), "m1".into(), tokens(1_000_000, 0, 0, 0)),
                ("b".into(), "m1".into(), tokens(0, 1_000_000, 0, 0)),
                ("b".into(), "mystery".into(), tokens(5, 5, 0, 0)),
                ("c".into(), "mystery".into(), tokens(1, 0, 0, 0)),
                ("d".into(), "idle".into(), TokenCounts::default()),
            ],
            &table,
        );
        assert_eq!(s.rows.len(), 5);
        assert_eq!(s.tokens.total(), 2_000_011);
        assert!((s.cost.unwrap() - 18.0).abs() < 1e-9);
        assert_eq!(s.unpriced, vec!["mystery".to_string()]);
        assert!(!s.is_complete());
        assert_eq!(s.rows[2].cost, None);

        let none = UsageSummary::build(vec![("a".into(), "mystery".into(), tokens(1, 1, 1, 1))], &table);
        assert_eq!(none.cost, None);
        let empty = UsageSummary::build(vec![], &table);
        assert!(empty.is_complete() && empty.cost.is_none());
    }

    #[test]
    fn formatting() {
        assert_eq!(format_tokens(812), "812");
        assert_eq!(format_tokens(45_200), "45.2k");
        assert_eq!(format_tokens(1_234_567), "1.23M");
        assert_eq!(format_cost(None), "—");
        assert_eq!(format_cost(Some(0.0)), "$0.00");
        assert_eq!(format_cost(Some(0.0042)), "$0.0042");
        assert_eq!(format_cost(Some(12.345)), "$12.35");
    }
}
