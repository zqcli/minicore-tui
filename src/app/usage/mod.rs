//! `/usage` full-screen view state, native `HostClient::usage_query` loading,
//! scoped query caching, and keyboard/mouse input handlers.

mod cache;
mod input;
mod query;
mod view;

use minicore_host_core::{SessionContextSnapshot, SessionInfo};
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
pub(crate) use cache::{SessionUsage, UsageQueryState, UsageQuotaState};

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
    Combined { subagents: usize },
}

impl UsageSessionTarget {
    pub(super) fn key(&self) -> UsageTargetKey {
        match self {
            Self::Main => UsageTargetKey::Main,
            Self::Subagent { target, .. } => UsageTargetKey::Session(target.clone()),
            Self::Combined { .. } => UsageTargetKey::Combined,
        }
    }

    pub fn chip_label(&self) -> String {
        match self {
            Self::Main => "Main".to_owned(),
            Self::Subagent { label, .. } => label.clone(),
            Self::Combined { subagents } => format!("All (+{subagents})"),
        }
    }
}

/// Selection follows identity when task status changes reorder the target strip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum UsageTargetKey {
    #[default]
    Main,
    Session(SessionRef),
    Combined,
}

impl UsageTargetKey {
    pub(super) fn index(&self, targets: &[UsageSessionTarget]) -> usize {
        targets
            .iter()
            .position(|target| target.key() == *self)
            .unwrap_or(0)
    }
}

/// Optional context/configuration for a nonresident usage target.
#[derive(Default)]
pub struct SubagentUsageMeta {
    pub info: Option<SessionInfo>,
    pub context: Option<SessionContextSnapshot>,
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
    /// Consumed once the selected ranking row has actually been laid out.
    pub(super) reveal_session: bool,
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
pub(super) struct OverallScope {
    pub(super) range: UsageRange,
    pub(super) include_delegated: bool,
}

#[cfg(test)]
#[path = "../usage_tests.rs"]
mod tests;
