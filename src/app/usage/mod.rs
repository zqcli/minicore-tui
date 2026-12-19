//! `/usage` full-screen view state, native `HostClient::usage_query` loading,
//! scoped query caching, and keyboard/mouse input handlers.

mod cache;
mod input;
mod query;
mod targets;
mod view;

use minicore_host_protocol::SessionRef;

use crate::usage::{OverallPane, UsageMetric, UsageRange, UsageTab};

#[cfg(test)]
use super::{App, Msg, Overlay};
#[cfg(test)]
use minicore_host_core::{ContextOccupancySource, ObservationEvent};
#[cfg(test)]
use minicore_host_protocol::CallOptions;

pub use cache::UsageCache;
use cache::{SessionTreeState, SessionTreeUsage};
pub(crate) use cache::{SessionUsage, SessionUsageSummaryState, UsageQueryState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsagePlaceholder {
    NoSession,
    Missing,
    Loading,
    Failed,
}

/// Selectable target inside the `/usage` `Session` tab when delegated subagents exist.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum UsageSessionTarget {
    /// Current foreground main session (default).
    Main,
    /// One specific delegated subagent belonging to the current main session.
    Subagent {
        target: SessionRef,
        label: String,
        ephemeral: bool,
    },
    /// Combined rollup of main + all delegated subagents.
    Combined,
}

impl UsageSessionTarget {
    pub(crate) fn key(&self) -> UsageTargetKey {
        match self {
            Self::Main => UsageTargetKey::Main,
            Self::Subagent { target, .. } => UsageTargetKey::Session(target.clone()),
            Self::Combined => UsageTargetKey::Combined,
        }
    }

    pub fn chip_label(&self) -> &str {
        match self {
            Self::Main => "Main",
            Self::Subagent { label, .. } => label,
            Self::Combined => "All",
        }
    }
}

/// Selection follows identity when task status changes reorder the target strip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum UsageTargetKey {
    #[default]
    Main,
    Session(SessionRef),
    Combined,
}

impl UsageTargetKey {
    fn matches(&self, target: &UsageSessionTarget) -> bool {
        match (self, target) {
            (Self::Main, UsageSessionTarget::Main)
            | (Self::Combined, UsageSessionTarget::Combined) => true,
            (Self::Session(id), UsageSessionTarget::Subagent { target, .. }) => id == target,
            _ => false,
        }
    }

    pub(super) fn index(&self, targets: &[UsageSessionTarget]) -> usize {
        targets
            .iter()
            .position(|target| self.matches(target))
            .unwrap_or(0)
    }
}

/// State owned by `Overlay::Usage`.
#[derive(Clone, Debug)]
pub struct UsageOverlay {
    pub tab: UsageTab,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub selected_session: usize,
    /// Keep the selected ranking row visible until the user scrolls independently.
    pub(crate) reveal_session: bool,
    pub(super) selected_target: UsageTargetKey,
    pub scroll: usize,
}

impl UsageOverlay {
    pub fn new(tab: UsageTab) -> Self {
        Self {
            tab,
            metric: UsageMetric::Tokens,
            range: UsageRange::AllTime,
            pane: OverallPane::Models,
            include_delegated: true,
            selected_session: 0,
            reveal_session: true,
            selected_target: UsageTargetKey::Main,
            scroll: 0,
        }
    }

    pub(super) fn overall_scope(&self) -> OverallScope {
        OverallScope {
            range: self.range,
            include_delegated: self.include_delegated,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverallScope {
    pub range: UsageRange,
    pub include_delegated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanScope {
    Overall(OverallScope),
    Tree(SessionRef),
}

#[cfg(test)]
#[path = "../usage_tests.rs"]
mod tests;
