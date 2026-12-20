//! Reconcile Usage navigation when Tasks, the catalog or Host ledger change.

use std::collections::{HashMap, HashSet};

use minicore_host_protocol::SessionRef;

use super::{UsageSessionTarget, UsageTargetKey};
use crate::app::{App, Msg, Overlay, SessionOp};
use crate::usage::UsageTab;

fn label_or_short_id(candidate: Option<&str>, session_id: &str) -> String {
    candidate
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| crate::wrap::sanitize(s).into_owned())
        .unwrap_or_else(|| format!("#{}", crate::app::overlay::short_session_id(session_id)))
}

impl App {
    /// Returns the ordered selectable targets on `/usage` `Session` tab:
    /// `[Main]` when no delegated subagents exist, or
    /// `[Main, subagent_1, ..., subagent_N, All]` when subagents exist.
    fn discover_usage_targets(&self) -> Vec<UsageSessionTarget> {
        let Some(current) = self.resident.current() else {
            return Vec::new();
        };
        let root = current.address();
        let mut seen = HashSet::new();
        seen.insert(root.clone());

        let mut raw_children: Vec<(SessionRef, String, bool)> = Vec::new();

        // 1. Live & historical delegated tasks observed in the current conversation.
        for item in crate::app::overlay::async_tasks_for(self, &root) {
            if let Some((target, unavailable)) = item.open_target()
                && seen.insert(target.clone())
            {
                let label = item
                    .task_name()
                    .map(|name| crate::wrap::sanitize(name).into_owned())
                    .or_else(|| item.agent_name(self))
                    .unwrap_or_else(|| format!("#{}", item.short_id()));
                let ephemeral = unavailable
                    || self.resident.find(&target).is_some_and(|s| {
                        s.info.mode == minicore_host_protocol::StorageMode::Memory
                    });
                raw_children.push((target, label, ephemeral));
            }
        }

        // 2. Catalog sessions attributed to this main session.
        for summary in self.sessions() {
            let belongs = summary.delegation_root.as_ref() == Some(&root)
                || summary.delegated_by.as_ref() == Some(&root);
            if !belongs {
                continue;
            }
            let target = crate::app::overlay::session_target(summary);
            if seen.insert(target.clone()) {
                let label = label_or_short_id(summary.title.as_deref(), summary.id.as_str());
                let ephemeral = summary.mode == minicore_host_protocol::StorageMode::Memory;
                raw_children.push((target, label, ephemeral));
            }
        }

        // 3. Reclaimed ephemeral (Memory) and historical children from Host's native usage ledger.
        if let Some(tree) = self
            .session_tree_usage()
            .and_then(|query| query.snapshot.as_deref())
        {
            for row in &tree.top_sessions {
                if !row.is_delegated {
                    continue;
                }
                let target = SessionRef {
                    agent_id: row.agent_id.clone(),
                    session_id: row.session_id.clone(),
                };
                if seen.insert(target.clone()) {
                    let label = label_or_short_id(
                        row.member_name.as_deref().or(row.title.as_deref()),
                        row.session_id.as_str(),
                    );
                    raw_children.push((target, label, row.ephemeral));
                }
            }
        }

        // Disambiguate duplicate labels with short session id suffix.
        let mut label_counts: HashMap<String, usize> = HashMap::new();
        for (_, label, _) in &raw_children {
            *label_counts.entry(label.to_lowercase()).or_default() += 1;
        }

        let mut targets = Vec::with_capacity(raw_children.len() + 2);
        targets.push(UsageSessionTarget::Main);
        for (target, label, ephemeral) in raw_children {
            let final_label = if label_counts
                .get(&label.to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1
            {
                format!(
                    "{label} #{}",
                    crate::app::overlay::short_session_id(target.session_id.as_str())
                )
            } else {
                label
            };
            targets.push(UsageSessionTarget::Subagent {
                target,
                label: final_label,
                ephemeral,
            });
        }
        if targets.len() > 1 {
            targets.push(UsageSessionTarget::Combined);
        }
        targets
    }

    pub(in crate::app) fn usage_targets_affected(&self, msg: &Msg) -> bool {
        if !matches!(&self.overlay, Overlay::Usage(u) if u.tab == UsageTab::Session) {
            return false;
        }
        let affects_tasks = |event: &minicore_host_core::ObservationEvent| {
            use minicore_host_core::{ActivityEvent, ObservationEvent};
            !matches!(
                event,
                ObservationEvent::Activity(
                    ActivityEvent::ModelOutput { .. }
                        | ActivityEvent::ToolOutput { .. }
                        | ActivityEvent::WebSearch { .. }
                )
            )
        };
        match msg {
            Msg::HostObserved(event) => affects_tasks(event),
            Msg::AgentCardRead(_, read) => {
                !matches!(read.as_ref(), crate::app::agent_cards::Read::Output { .. })
            }
            Msg::Session(_, op) => match op.as_ref() {
                SessionOp::Observed { event, .. } => affects_tasks(event),
                SessionOp::Baseline { .. }
                | SessionOp::History { .. }
                | SessionOp::HistoryReopened(_)
                | SessionOp::Older { .. }
                | SessionOp::State(_)
                | SessionOp::Info(..)
                | SessionOp::Tool(..)
                | SessionOp::Turn(..) => true,
                _ => false,
            },
            Msg::Ready(_)
            | Msg::Catalogs(_)
            | Msg::HostBaseline(_)
            | Msg::Opened(..)
            | Msg::CreationOpened(..)
            | Msg::TreeChanged { .. } => true,
            _ => false,
        }
    }

    pub(in crate::app) fn sync_usage_targets(&mut self) {
        if !matches!(&self.overlay, Overlay::Usage(u) if u.tab == UsageTab::Session) {
            return;
        }
        self.usage_cache.targets = self.discover_usage_targets();
        if let Overlay::Usage(u) = &self.overlay
            && u.selected_target != UsageTargetKey::Main
            && !self
                .usage_cache
                .targets
                .iter()
                .any(|t| u.selected_target.matches(t))
        {
            self.select_usage_target_key(UsageTargetKey::Main);
        }
    }

    pub(crate) fn selected_usage_target(&self) -> (&[UsageSessionTarget], usize) {
        let targets = &self.usage_cache.targets;
        match &self.overlay {
            Overlay::Usage(u) if u.tab == UsageTab::Session => {
                (targets, u.selected_target.index(targets))
            }
            _ => (&[], 0),
        }
    }

    pub(super) fn select_usage_target(&mut self, index: usize) {
        let Some(target) = self
            .usage_cache
            .targets
            .get(index)
            .map(UsageSessionTarget::key)
        else {
            return;
        };
        self.select_usage_target_key(target);
    }

    pub(super) fn select_usage_target_key(&mut self, target: UsageTargetKey) {
        if let Overlay::Usage(u) = &mut self.overlay
            && u.tab == UsageTab::Session
            && self.usage_cache.targets.iter().any(|t| target.matches(t))
            && u.selected_target != target
        {
            u.selected_target = target;
            u.scroll = 0;
            self.scan_selected_session_target();
        }
    }

    pub(super) fn scan_selected_session_target(&mut self) {
        let (targets, idx) = self.selected_usage_target();
        match targets.get(idx).cloned() {
            Some(UsageSessionTarget::Main) | None => self.start_session_usage_scan(),
            Some(UsageSessionTarget::Subagent { target, .. }) => {
                self.abort_usage_scan();
                self.load_session_usage(target, true);
            }
            Some(UsageSessionTarget::Combined) => {
                if let Some(root) = self.resident.current().map(|s| s.address()) {
                    self.abort_usage_scan();
                    self.spawn_session_tree_query(root);
                }
            }
        }
    }
}
