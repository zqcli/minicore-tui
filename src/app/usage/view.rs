//! Read-only projections from the matching Host snapshot and resident context.

use minicore_host_core::UsageQueryResult;

use super::{SessionTreeState, SessionUsageSummaryState, UsagePlaceholder, UsageSessionTarget};
use crate::app::App;
use crate::usage::{
    ContextUsage, OverallStats, SessionStats, UsageMetric, overall_stats_from_host,
    session_stats_with_context,
};

pub(crate) struct SessionProjection<'a> {
    result: &'a UsageQueryResult,
    pub context: ContextUsage,
    pub resident: bool,
}

impl SessionProjection<'_> {
    pub fn into_stats(self) -> SessionStats {
        let mut stats = session_stats_with_context(self.result, self.context);
        stats.context_unavailable = !self.resident;
        stats
    }
}

impl App {
    pub(crate) fn session_usage_placeholder(
        &self,
        target: &UsageSessionTarget,
    ) -> UsagePlaceholder {
        let Some(current) = self.resident.current() else {
            return UsagePlaceholder::NoSession;
        };
        let summary = match target {
            UsageSessionTarget::Main => self.session_usage_summary(&current.address()),
            UsageSessionTarget::Subagent { target, .. } => self.session_usage_summary(target),
            UsageSessionTarget::Combined => {
                return match self.session_tree_usage().map(|tree| &tree.state) {
                    Some(SessionTreeState::Loading) => UsagePlaceholder::Loading,
                    Some(SessionTreeState::Failed) => UsagePlaceholder::Failed,
                    _ => UsagePlaceholder::Missing,
                };
            }
        };
        match summary {
            SessionUsageSummaryState::Loading => UsagePlaceholder::Loading,
            SessionUsageSummaryState::Failed => UsagePlaceholder::Failed,
            _ => UsagePlaceholder::Missing,
        }
    }

    pub(super) fn compute_session_target_stats(
        &self,
        target: &UsageSessionTarget,
    ) -> Option<SessionStats> {
        self.session_projection(target)
            .map(SessionProjection::into_stats)
    }

    pub(crate) fn session_projection(
        &self,
        target: &UsageSessionTarget,
    ) -> Option<SessionProjection<'_>> {
        let (result, session) = match target {
            UsageSessionTarget::Main => {
                let session = self.resident.current()?;
                (
                    self.session_usage_result(&session.address())?,
                    Some(session),
                )
            }
            UsageSessionTarget::Subagent { target, .. } => (
                self.session_usage_result(target)?,
                self.resident.find(target),
            ),
            UsageSessionTarget::Combined => {
                let query = self.session_tree_usage()?;
                if !matches!(query.state, SessionTreeState::Ready) {
                    return None;
                }
                (query.snapshot.as_deref()?, self.resident.current())
            }
        };
        let window = session.and_then(|s| self.declared_context_window(s));
        let context = session.and_then(|s| s.context.as_ref());
        let live = session.and_then(|s| s.live.as_ref());
        Some(SessionProjection {
            result,
            context: ContextUsage::from_context(context, window).with_live(live, window),
            resident: session.is_some(),
        })
    }

    pub(crate) fn compute_current_overall_stats(
        &self,
        metric: UsageMetric,
        weeks: usize,
    ) -> Option<OverallStats> {
        let host_result = self.overall_usage_result()?;
        let (now, tz) = self.usage_clock();
        Some(overall_stats_from_host(
            host_result,
            metric,
            weeks,
            now,
            &tz,
        ))
    }
}
