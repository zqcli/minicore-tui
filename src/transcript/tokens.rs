//! Token totals, per-run usage aggregation, and latest response metrics.

use minicore_host_core::{ModelResponseData, UsageScope};
use minicore_host_runtime::model::{ModelTiming, Usage};

use super::Transcript;

/// Authoritative usage and timing of the latest complete assistant response
/// observed in this transcript, used for footer decode speed parity with `/usage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestResponseMetrics {
    pub position: u64,
    pub model: Option<String>,
    pub usage: Usage,
    pub generated_tokens: Option<u64>,
    pub scope: UsageScope,
    pub timing: Option<ModelTiming>,
}

/// Provider-reported counts. Missing fields are not zero, even within a
/// Session that switches providers.
#[derive(Clone, Copy, Debug, Default)]
pub struct TokenTotals {
    counts: [Option<u64>; 3],
    missing: [bool; 3],
}

impl TokenTotals {
    pub(crate) fn add(&mut self, usage: Usage) {
        // Host usage separates generated text and reasoning. If only one is
        // known, show its subtotal with the existing incomplete marker.
        let output = usage.output_tokens();
        let reasoning = usage.reasoning_tokens();
        self.missing[1] |= output.is_none() || reasoning.is_none();
        let generated = output
            .or(reasoning)
            .map(|_| output.unwrap_or(0).saturating_add(reasoning.unwrap_or(0)));
        let counts = [usage.input_tokens(), generated, usage.cache_read_tokens()];
        for (index, count) in counts.into_iter().enumerate() {
            if let Some(count) = count {
                self.counts[index] = Some(self.counts[index].unwrap_or(0).saturating_add(count));
            } else {
                self.missing[index] = true;
            }
        }
    }

    pub fn counts(self) -> [(Option<u64>, bool); 3] {
        std::array::from_fn(|index| (self.counts[index], self.missing[index]))
    }
}

/// Usage reported by the responses in a run. Each count sums its known values
/// while tracking whether any counted step omitted that field.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RunUsage {
    pub prompt: Option<u64>,
    pub generated: Option<u64>,
    pub cache_read: Option<u64>,
    pub provider_total: Option<u64>,
    pub prompt_incomplete: bool,
    pub generated_incomplete: bool,
    pub cache_read_incomplete: bool,
}

impl RunUsage {
    pub fn cache_hit_pct(self) -> Option<f64> {
        if self.prompt_incomplete || self.cache_read_incomplete {
            return None;
        }
        let prompt = self.prompt?;
        let read = self.cache_read?;
        if prompt == 0 || read > prompt {
            return None;
        }
        Some((read as f64 / prompt as f64) * 100.0)
    }

    pub(super) fn add(self, other: Self) -> Self {
        fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                _ => a.or(b),
            }
        }
        Self {
            prompt: sum(self.prompt, other.prompt),
            generated: sum(self.generated, other.generated),
            cache_read: sum(self.cache_read, other.cache_read),
            provider_total: sum(self.provider_total, other.provider_total),
            prompt_incomplete: self.prompt_incomplete
                || other.prompt_incomplete
                || (self.prompt.is_some() != other.prompt.is_some()),
            generated_incomplete: self.generated_incomplete
                || other.generated_incomplete
                || (self.generated.is_some() != other.generated.is_some()),
            cache_read_incomplete: self.cache_read_incomplete
                || other.cache_read_incomplete
                || (self.cache_read.is_some() != other.cache_read.is_some())
                || (self.prompt.is_some() && self.cache_read.is_none())
                || (other.prompt.is_some() && other.cache_read.is_none()),
        }
    }
}

impl Transcript {
    pub fn token_totals(&self) -> TokenTotals {
        self.tokens
    }

    /// Latest complete assistant response not superseded by a later compaction marker.
    pub fn latest_response(&self) -> Option<&LatestResponseMetrics> {
        self.latest_response.as_ref().filter(|latest| {
            self.latest_compaction_position
                .is_none_or(|c| latest.position > c)
        })
    }

    /// Keep observed preview counters without double-counting history replay.
    /// Full scoped totals and Context come from dedicated Host queries.
    pub(crate) fn record_usage(&mut self, position: u64, usage: Usage) {
        if self.usage_positions.insert(position) {
            self.tokens.add(usage);
        }
    }

    pub(crate) fn record_response_metrics(&mut self, position: u64, response: &ModelResponseData) {
        if self
            .latest_response
            .as_ref()
            .is_none_or(|prev| position >= prev.position)
        {
            self.latest_response = Some(LatestResponseMetrics {
                position,
                model: response.model.as_ref().map(|m| m.as_str().to_owned()),
                usage: response.usage,
                generated_tokens: response.generated_tokens,
                scope: response.usage_scope,
                timing: response.timing,
            });
        }
    }

    pub(crate) fn record_compaction_position(&mut self, position: u64) {
        self.latest_compaction_position = Some(
            self.latest_compaction_position
                .map_or(position, |prev| prev.max(position)),
        );
    }
}

pub(super) fn run_usage(
    usage: &Usage,
    prompt: Option<u64>,
    generated: Option<u64>,
) -> Option<RunUsage> {
    let counts = RunUsage {
        prompt: prompt.or(usage.provider_input_tokens()).or_else(|| {
            usage
                .input_tokens()?
                .checked_add(usage.cache_read_tokens()?)?
                .checked_add(usage.cache_write_tokens()?)
        }),
        generated: generated.or(usage.provider_output_tokens()).or_else(|| {
            usage
                .output_tokens()?
                .checked_add(usage.reasoning_tokens()?)
        }),
        cache_read: usage.cache_read_tokens(),
        provider_total: usage.provider_total_tokens(),
        ..RunUsage::default()
    };
    (counts != RunUsage::default() && has_reported_usage(usage, counts)).then_some(counts)
}

/// Ignore all-zero placeholders from intermediate external tool-call waves.
fn has_reported_usage(usage: &Usage, counts: RunUsage) -> bool {
    [
        counts.prompt,
        counts.generated,
        counts.cache_read,
        counts.provider_total,
        usage.input_tokens(),
        usage.output_tokens(),
        usage.reasoning_tokens(),
        usage.cache_write_tokens(),
    ]
    .into_iter()
    .flatten()
    .any(|value| value > 0)
}
