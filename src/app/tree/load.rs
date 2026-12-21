//! Async Host page loading and tree history mutations (select, fork, duplicate).

use minicore_host::{HostClient, SessionClient};
use minicore_host_core::{HistoryItemData, SessionTreeData, TurnRecordData};
use minicore_host_protocol::{
    CallError, FaultKind, SessionForkPlacement, SessionForkRequest, SessionRef, SessionTreeRequest,
    SessionTreeSelectRequest, TurnId,
};

use super::{PAGE, PageFocus, TreeFilter, TreeMode, TreeResult, TreeState};
use crate::app::filter_list::FilterList;
use crate::app::{App, LaunchSettings, Msg, NoticeLevel, Overlay, SessionOp, tasks};

// Tree rows are previews. Only the first input of the full Turn is its prompt.
async fn original_prompt(session: &SessionClient, turn: TurnId) -> Result<TreeResult, String> {
    let result = session
        .turn_result(turn.clone(), tasks::options())
        .await
        .map_err(|e| crate::fault::call_error_details(&e))?;
    if result.turn_id != turn {
        return Err("Prompt belongs to a different Turn".into());
    }
    for record in result.records() {
        if let TurnRecordData::Item(item) = record
            && let HistoryItemData::User { text, .. } = &item.item
        {
            return Ok(TreeResult::Prompt {
                source: result.session.clone(),
                text: text.clone(),
            });
        }
    }
    Err("Original prompt unavailable".into())
}

async fn changed(client: HostClient, target: SessionRef, draft: Option<String>) -> TreeResult {
    let opened = tasks::open(client, target.clone(), LaunchSettings::default(), None).await;
    TreeResult::Changed {
        target,
        draft,
        opened,
    }
}

impl App {
    fn prepare_tree(&mut self, mode: TreeMode) -> bool {
        let id = self.next_operation();
        let Some(session) = self.resident.current() else {
            self.notice(NoticeLevel::Info, "No session is open");
            return false;
        };
        self.overlay = Overlay::Tree(Box::new(TreeState {
            id,
            target: session.address(),
            frozen: Some(session.target()),
            origin: session
                .info
                .forked_from
                .as_ref()
                .and_then(|source| self.capture_target(&source.session)),
            mode,
            view_filter: if mode == TreeMode::Browse {
                TreeFilter::All
            } else {
                TreeFilter::Replies
            },
            source: session.info.forked_from.clone(),
            parent: session.info.tree_parent.clone(),
            rows: Vec::new(),
            visible: Vec::new(),
            list: FilterList::new(),
            start_offset: 0,
            next_offset: None,
            turn_count: 0,
            filtering: false,
            loading: false,
            load_task: None,
            pending: false,
            error: None,
        }));
        true
    }

    pub(in crate::app) fn open_tree(&mut self, mode: TreeMode) {
        if self.prepare_tree(mode) {
            self.load_tree_page(None, PAGE, PageFocus::Current);
        }
    }

    pub(super) fn load_tree_page(&mut self, offset: Option<u64>, limit: u16, focus: PageFocus) {
        let id = self.next_operation();
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        let Some(session) = self.resident.find(&tree.target) else {
            return;
        };
        let epoch = session.epoch;
        let expected = session.state.clone();
        let client = session.client.clone();
        tree.id = id;
        tree.loading = true;
        tree.error = None;
        if let Some(task) = tree.load_task.take() {
            task.abort();
        }
        let tx = self.host.tx.clone();
        let task = tokio::spawn(async move {
            let result = async {
                let page = client
                    .tree(SessionTreeRequest { offset, limit }, tasks::options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e))?;
                if page.source.host_id != expected.host_id
                    || page.source.host_incarnation != expected.host_incarnation
                    || page.source.agent_id != expected.agent_id
                    || page.source.session_id != expected.session_id
                {
                    return Err(
                        "Tree page belongs to a different Session or Host incarnation".into(),
                    );
                }
                if page
                    .data
                    .next_offset
                    .is_some_and(|next| next <= page.data.start_offset)
                {
                    return Err("Tree pagination did not advance".into());
                }
                Ok(page.data)
            }
            .await;
            let _ = tx
                .send(Msg::Session(
                    epoch,
                    Box::new(SessionOp::Tree(id, focus, result)),
                ))
                .await;
        });
        tree.load_task = Some(task.abort_handle());
    }

    pub(in crate::app) fn on_tree(
        &mut self,
        id: u64,
        focus: PageFocus,
        result: Result<SessionTreeData, String>,
    ) {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        if tree.id != id {
            return;
        }
        tree.loading = false;
        match result {
            Ok(page) => tree.install(page, focus),
            Err(error) => tree.error = Some(error),
        }
    }

    pub(super) fn tree_page(&mut self, forward: bool) {
        let Overlay::Tree(tree) = &self.overlay else {
            return;
        };
        if tree.loading || tree.pending {
            return;
        }
        let request = if forward {
            tree.next_offset
                .map(|offset| (offset, PAGE, PageFocus::First))
        } else if tree.start_offset > 0 {
            let count = tree.start_offset.min(u64::from(PAGE)) as u16;
            Some((tree.start_offset - u64::from(count), count, PageFocus::Last))
        } else {
            None
        };
        if let Some((offset, limit, focus)) = request {
            self.load_tree_page(Some(offset), limit, focus);
        }
    }

    fn spawn_tree_change<F, Fut>(&mut self, id: u64, source: SessionRef, work: F)
    where
        F: FnOnce(HostClient) -> Fut + Send + 'static,
        Fut: Future<Output = Result<TreeResult, String>> + Send + 'static,
    {
        let client = self.host.client.clone();
        self.spawn_msg(async move {
            let result = work(client).await;
            Msg::TreeChanged { id, source, result }
        });
    }

    pub(in crate::app) fn duplicate_session(&mut self) {
        if !self.require_control() {
            return;
        }
        if !self.prepare_tree(TreeMode::Duplicate) {
            return;
        }
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        tree.loading = false;
        tree.pending = true;
        let id = tree.id;
        let source = tree.target.clone();
        let binding = tree.frozen.as_ref().expect("resident tree").binding();
        let work_source = source.clone();
        self.spawn_tree_change(id, source, move |client| async move {
            let session = client.session(work_source.session_id);
            let selected = session
                .tree(
                    SessionTreeRequest {
                        offset: None,
                        limit: 1,
                    },
                    tasks::options(),
                )
                .await
                .map_err(|e| crate::fault::call_error_details(&e))?
                .data
                .selected;
            let target = session
                .fork_session(
                    SessionForkRequest {
                        binding,
                        operation_id: tasks::operation_id()?,
                        turn_id: selected,
                        placement: SessionForkPlacement::Sibling,
                    },
                    tasks::options(),
                )
                .await
                .map_err(|e| crate::fault::call_error_details(&e))?
                .data;
            Ok(changed(client, target, None).await)
        });
    }

    pub(super) fn change_tree(
        &mut self,
        target: SessionRef,
        turn_id: Option<TurnId>,
        edit_prompt: bool,
        placement: Option<SessionForkPlacement>,
    ) {
        if !self.require_control() {
            return;
        }
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        let Some(frozen) = tree
            .frozen
            .iter()
            .chain(tree.origin.iter())
            .find(|f| f.session == target)
            .cloned()
        else {
            tree.error =
                Some("Session binding unavailable · refresh Sessions and reopen tree".into());
            return;
        };
        let id = tree.id;
        let source = tree.target.clone();
        if !self.require_target(&frozen) {
            self.close_overlay();
            return;
        }
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        if placement.is_none() && !edit_prompt && self.resident.agy_bound(&target) {
            self.notice(NoticeLevel::Usage, "/fork to branch · AGY history is fixed");
            return;
        }
        let read_only = edit_prompt
            && self
                .resident
                .find_exact(&target)
                .is_some_and(|s| s.info.config.source.as_str() == "agy");
        tree.pending = true;
        tree.error = None;
        let binding = frozen.binding();
        self.spawn_tree_change(id, source, move |client| async move {
            let session = client.session(&target.session_id);
            if let Some(placement) = placement {
                let forked = session
                    .fork_session(
                        SessionForkRequest {
                            binding,
                            operation_id: tasks::operation_id()?,
                            turn_id,
                            placement,
                        },
                        tasks::options(),
                    )
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e))?
                    .data;
                return Ok(changed(client, forked, None).await);
            }
            if read_only && let Some(turn) = turn_id.as_ref() {
                return original_prompt(&session, turn.clone()).await;
            }
            let selection = session
                .tree_select(
                    SessionTreeSelectRequest {
                        binding,
                        reset_remote: false,
                        turn_id: turn_id.clone(),
                        edit_prompt,
                    },
                    tasks::options(),
                )
                .await;
            match selection {
                Ok(selection) => Ok(changed(client, target, selection.data.draft).await),
                Err(CallError::Business(fault))
                    if edit_prompt && fault.kind() == Some(FaultKind::SessionTreeUnsupported) =>
                {
                    original_prompt(&session, turn_id.ok_or("Original prompt unavailable")?).await
                }
                Err(error) => Err(crate::fault::call_error_details(&error)),
            }
        });
    }

    pub(in crate::app) fn on_tree_changed(
        &mut self,
        id: u64,
        source: SessionRef,
        result: Result<TreeResult, String>,
    ) {
        let owns_view = matches!(&self.overlay, Overlay::Tree(tree) if tree.id == id);
        let (target, draft, opened) = match result {
            Ok(TreeResult::Changed {
                target,
                draft,
                opened,
            }) => (target, draft, opened),
            Ok(TreeResult::Prompt { source, text }) => {
                let Overlay::Tree(tree) = &mut self.overlay else {
                    return;
                };
                if tree.id != id {
                    return;
                }
                tree.pending = false;
                if !self.resident.current().is_some_and(|session| {
                    tree.frozen.as_ref() == Some(&session.target())
                        && session.history.same_log(&source)
                }) {
                    self.close_overlay();
                    self.error("Session binding changed · prompt restore cancelled");
                } else if self.composer.is_empty() {
                    self.close_overlay();
                    self.composer.set_text(&text);
                } else {
                    self.notice(
                        NoticeLevel::Info,
                        "Save or clear your draft before restoring a historical prompt",
                    );
                }
                return;
            }
            Err(error) => {
                if let Overlay::Tree(tree) = &mut self.overlay
                    && tree.id == id
                {
                    tree.pending = false;
                    tree.error = Some(error);
                } else {
                    self.with_notice_for(&source, |app| app.error(error));
                }
                return;
            }
        };
        let current = self
            .resident
            .current()
            .is_some_and(|s| s.address() == target);
        if opened.is_ok() && (owns_view || current) && target != source {
            self.clear_return_stack();
        }
        self.replace_session_history(target, draft, opened, owns_view || current);
    }

    pub(in crate::app) fn replace_session_history(
        &mut self,
        target: SessionRef,
        draft: Option<String>,
        opened: Result<Box<tasks::Opened>, String>,
        select: bool,
    ) {
        let current = self.current_ref().as_ref() == Some(&target);
        // Route history has changed. A new epoch drops old subscriptions, reads,
        // cursors, tools, usage/layout caches and the old transcript together.
        let (mut saved, returned) = self
            .resident
            .find_mut(&target)
            .map(|s| {
                (
                    std::mem::take(&mut s.draft),
                    std::mem::take(&mut s.returned),
                )
            })
            .unwrap_or_default();
        if current {
            let _ = self.suspend_inbox_edit();
            saved = self.composer.take_draft();
        }
        if let Some(text) = draft {
            saved = Default::default();
            saved.append_text(&text);
        }
        self.resident.remove(&target);
        self.retire_agent_observers();
        match opened {
            Ok(opened) => {
                let epoch = self.install_opened(*opened, false);
                self.session_mut(epoch).draft = saved;
                self.session_mut(epoch).returned = returned;
                if select {
                    self.select_session(Some(epoch));
                } else if current {
                    // A passive refresh must preserve overlays and any pending navigation.
                    self.resident.select(Some(epoch));
                    let draft = self.session_mut(epoch).take_draft();
                    self.composer.restore_submission(draft);
                    self.view.scroll = crate::app::Scroll::Follow;
                    self.view.reset_for_session();
                }
                self.refresh_catalogs();
            }
            Err(error) => {
                if select {
                    self.overlay = Overlay::None;
                }
                if current {
                    self.composer
                        .restore_submission(saved.with_returned(returned));
                }
                self.notice(
                    NoticeLevel::Error,
                    format!(
                        "History change saved, but opening Session {} failed: {error}. Reopen it from /sessions without repeating the action.",
                        target.session_id
                    ),
                );
                self.refresh_catalogs();
            }
        }
    }
}
