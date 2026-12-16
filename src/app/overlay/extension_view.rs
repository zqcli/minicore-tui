//! One command invocation and its descendants. A panel owns its local waiter.
use minicore_host_protocol::*;
use serde_json::Value;

use crate::app::{FilterList, picker};

#[derive(Debug)]
pub struct ExtensionViewState {
    pub host_incarnation: HostIncarnation,
    pub config_revision: ConfigRevision,
    pub session_ref: Option<SessionRef>,
    pub session_revision: Option<ConfigRevision>,
    pub panel_instance_id: u64,
    pub request_seq: u64,
    pub loading: bool,
    pub extension_id: ExtensionId,
    pub command: String,
    pub args: Option<Value>,
    pub result: Option<ExtensionCallResult>,
    pub error: Option<String>,
    pub list: FilterList,
    pub filtering: bool,
    pub(in crate::app) matched: Vec<usize>,
    pub(crate) layout: Option<crate::ui::views::extension_view::Layout>,
    pub scroll: usize,
    pub visible_rows: usize,
    pub selected_action: usize,
    pub(in crate::app) waiter: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for ExtensionViewState {
    fn drop(&mut self) {
        if let Some(waiter) = self.waiter.take() {
            waiter.abort();
        }
    }
}

impl ExtensionViewState {
    pub fn view(&self) -> Option<&ExtensionView> {
        self.result.as_ref()?.view.as_ref()
    }

    fn all_items(&self) -> &[ExtensionListItem] {
        match self.view() {
            Some(ExtensionView::List { items, .. }) => items.as_slice(),
            _ => &[],
        }
    }

    pub fn items(&self) -> impl ExactSizeIterator<Item = &ExtensionListItem> {
        let items = self.all_items();
        self.matched.iter().map(move |&i| &items[i])
    }

    /// Refresh together with the filter or accepted response, before the next key.
    pub(in crate::app) fn reindex(&mut self) {
        self.layout = None;
        self.matched = self
            .all_items()
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.list.filter.is_empty()
                    || [
                        Some(item.title.as_str()),
                        item.subtitle.as_deref(),
                        item.badge.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|field| picker::fuzzy_match(field, &self.list.filter))
            })
            .map(|(i, _)| i)
            .collect();
    }

    /// Item actions carry an item id. Global actions never inherit the selection.
    pub fn actions(&self) -> Vec<(Option<&str>, &ExtensionViewAction)> {
        let Some(result) = &self.result else {
            return vec![];
        };
        let mut actions = Vec::new();
        if let Some(item) = self.items().nth(self.list.selected) {
            actions.extend(item.actions.iter().map(|a| (Some(item.id.as_str()), a)));
        }
        let view_actions = match self.view() {
            Some(ExtensionView::List { actions, .. } | ExtensionView::Detail { actions, .. }) => {
                actions.as_slice()
            }
            None => &[],
        };
        // A global fallback must not bypass a selected item or view's safeguards.
        for action in view_actions.iter().chain(&result.actions) {
            if !actions.iter().any(|(_, a)| a.id == action.id) {
                actions.push((None, action));
            }
        }
        actions
    }
}
