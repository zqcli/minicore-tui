//! Provider-hosted web search step state and presentation helpers.

use std::time::{Duration, Instant};

use minicore_host_protocol::Timestamp;
use minicore_host_runtime::model::{
    WebSearchAction, WebSearchCall, WebSearchPhase, WebSearchSource,
};

use super::RequestKey;

/// Stable identity of one hosted web search call within a model response.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WebSearchKey {
    pub request: RequestKey,
    pub id: String,
}

/// One observed live phase transition for a hosted web search step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSearchPhaseEntry {
    pub phase: WebSearchPhase,
    pub at: Option<Instant>,
    pub elapsed: Option<Duration>,
}

/// Presentation state for a provider-hosted `web_search_call` item.
#[derive(Clone, Debug)]
pub struct WebSearchStep {
    pub key: WebSearchKey,
    pub phase: WebSearchPhase,
    pub action: Option<WebSearchAction>,
    pub started_at: Option<Instant>,
    pub recorded_at: Option<Timestamp>,
    pub duration: Option<Duration>,
    pub phases: Vec<WebSearchPhaseEntry>,
    pub expanded: Option<bool>,
}

impl WebSearchStep {
    pub fn new_live(
        key: WebSearchKey,
        phase: WebSearchPhase,
        action: Option<WebSearchAction>,
        recorded_at: Timestamp,
    ) -> Self {
        let now = Instant::now();
        Self {
            key,
            phase,
            action,
            started_at: Some(now),
            recorded_at: Some(recorded_at),
            duration: phase.is_terminal().then_some(Duration::ZERO),
            phases: vec![WebSearchPhaseEntry {
                phase,
                at: Some(now),
                elapsed: None,
            }],
            expanded: None,
        }
    }

    pub fn from_history(key: WebSearchKey, call: &WebSearchCall, recorded_at: Timestamp) -> Self {
        Self::from_history_phase(key, call, call.phase(), recorded_at)
    }

    pub(super) fn from_history_phase(
        key: WebSearchKey,
        call: &WebSearchCall,
        phase: WebSearchPhase,
        recorded_at: Timestamp,
    ) -> Self {
        Self {
            key,
            phase,
            action: call.action().cloned(),
            started_at: None,
            recorded_at: Some(recorded_at),
            duration: None,
            phases: Vec::new(),
            expanded: None,
        }
    }

    fn transition_phase(
        &mut self,
        phase: WebSearchPhase,
        now: Instant,
        append_if_empty: bool,
    ) -> bool {
        let mut changed = false;
        if phase != self.phase {
            if let Some(prev) = self.phases.last_mut()
                && prev.elapsed.is_none()
            {
                prev.elapsed = prev.at.map(|at| now.saturating_duration_since(at));
            }
            if append_if_empty || !self.phases.is_empty() {
                self.phases.push(WebSearchPhaseEntry {
                    phase,
                    at: Some(now),
                    elapsed: None,
                });
            }
            self.phase = phase;
            changed = true;
        }
        if phase.is_terminal()
            && self.duration.is_none()
            && let Some(started) = self.started_at
        {
            self.duration = Some(now.saturating_duration_since(started));
            changed = true;
        }
        changed
    }

    /// Settles an interrupted live search as `Incomplete`, closing the live
    /// phase trail without inventing a duration when no live start was seen.
    pub fn settle_interrupted(&mut self) -> bool {
        if !self.is_live() {
            return false;
        }
        self.transition_phase(WebSearchPhase::Incomplete, Instant::now(), false)
    }

    pub fn apply_live_update(
        &mut self,
        phase: WebSearchPhase,
        action: Option<WebSearchAction>,
        recorded_at: Timestamp,
    ) -> bool {
        let now = Instant::now();
        if self.recorded_at.is_none() {
            self.recorded_at = Some(recorded_at);
        }
        if self.started_at.is_none() {
            self.started_at = Some(now);
        }
        let mut changed = self.transition_phase(phase, now, true);
        if let Some(next_action) = action
            && self.action.as_ref() != Some(&next_action)
        {
            self.action = Some(next_action);
            changed = true;
        }
        changed
    }

    /// Reconciles persisted or final response data without dropping live timing,
    /// phase history, or user expand/collapse state.
    pub fn reconcile_history(&mut self, call: &WebSearchCall, recorded_at: Timestamp) -> bool {
        self.reconcile_history_phase(call, call.phase(), recorded_at)
    }

    pub(super) fn reconcile_history_phase(
        &mut self,
        call: &WebSearchCall,
        phase: WebSearchPhase,
        recorded_at: Timestamp,
    ) -> bool {
        if self.recorded_at.is_none() {
            self.recorded_at = Some(recorded_at);
        }
        let mut changed = self.transition_phase(phase, Instant::now(), false);
        if let Some(next_action) = call.action()
            && self.action.as_ref() != Some(next_action)
        {
            self.action = Some(next_action.clone());
            changed = true;
        }
        changed
    }

    pub const fn is_live(&self) -> bool {
        !self.phase.is_terminal()
    }

    pub fn is_expanded(&self, all_expanded: bool) -> bool {
        self.expanded.unwrap_or(all_expanded)
    }

    pub fn toggle_expanded(&mut self, all_expanded: bool) {
        let open = !self.is_expanded(all_expanded);
        self.expanded = (open != all_expanded).then_some(open);
    }

    pub fn live_elapsed(&self) -> Duration {
        self.duration
            .or_else(|| self.started_at.map(|started| started.elapsed()))
            .unwrap_or(Duration::ZERO)
    }

    /// Deduplicated ordered query strings reported by the provider.
    pub fn queries(&self) -> Vec<&str> {
        let Some(WebSearchAction::Search { query, queries, .. }) = self.action.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in queries {
            let trimmed = item.trim();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
        if let Some(single) = query.as_deref().map(str::trim)
            && !single.is_empty()
            && !out.contains(&single)
        {
            out.push(single);
        }
        out
    }

    pub fn sources(&self) -> &[WebSearchSource] {
        match self.action.as_ref() {
            Some(WebSearchAction::Search { sources, .. }) => sources,
            _ => &[],
        }
    }

    pub fn activity_label(&self) -> &'static str {
        match self.action.as_ref() {
            Some(WebSearchAction::OpenPage { .. }) => "opening page",
            Some(WebSearchAction::FindInPage { .. }) => "searching page",
            _ => "searching web",
        }
    }

    /// Concise single-line subject shared by folded headers, Working previews, and plain text.
    pub fn header_subject(&self) -> String {
        match self.action.as_ref() {
            Some(WebSearchAction::Search { .. }) => {
                let queries = self.queries();
                match queries.as_slice() {
                    [] => "web search".to_owned(),
                    [only] => (*only).to_owned(),
                    [first, rest @ ..] => format!("{first} (+{})", rest.len()),
                }
            }
            Some(WebSearchAction::OpenPage { url }) => match url.as_deref() {
                Some(url) if !url.trim().is_empty() => format!("open {}", url.trim()),
                _ => "open page".to_owned(),
            },
            Some(WebSearchAction::FindInPage { pattern, url }) => {
                let pat = pattern.trim();
                match url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
                    Some(url) => format!("find \"{pat}\" · {}", compact_url(url)),
                    None => format!("find \"{pat}\""),
                }
            }
            None => match self.phase {
                WebSearchPhase::InProgress => "preparing web search…".to_owned(),
                WebSearchPhase::Searching => "searching web…".to_owned(),
                WebSearchPhase::Completed | WebSearchPhase::Failed | WebSearchPhase::Incomplete => {
                    "web search".to_owned()
                }
            },
        }
    }

    pub fn searchable_body(&self) -> String {
        let mut parts = Vec::new();
        match self.action.as_ref() {
            Some(WebSearchAction::Search { sources, .. }) => {
                for query in self.queries() {
                    parts.push(query.to_owned());
                }
                for source in sources {
                    parts.push(source.url().to_owned());
                }
            }
            Some(WebSearchAction::OpenPage { url: Some(url) }) => {
                parts.push(url.clone());
            }
            Some(WebSearchAction::FindInPage { pattern, url }) => {
                parts.push(pattern.clone());
                if let Some(url) = url {
                    parts.push(url.clone());
                }
            }
            Some(WebSearchAction::OpenPage { url: None }) | None => {}
        }
        parts.join("\n")
    }
}

fn compact_url(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
}
