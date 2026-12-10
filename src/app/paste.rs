//! Explicit native clipboard reads stay attached to the editor that requested them.

use std::ops::Range;

use minicore_host_protocol::SessionRef;

use super::{App, Msg, NoticeLevel, Overlay, Session};
use crate::clipboard::PastePayload;

#[derive(Debug, PartialEq, Eq)]
pub enum PasteTarget {
    Composer {
        session: Option<SessionRef>,
        version: u64,
        cursor: usize,
        selection: Option<Range<usize>>,
    },
    TaskComposer {
        target: Option<SessionRef>,
        version: u64,
        cursor: usize,
        selection: Option<Range<usize>>,
    },
    TextInteraction {
        session: SessionRef,
        version: u64,
        cursor: usize,
        selection: Option<Range<usize>>,
    },
    Files {
        id: u64,
        filter: String,
    },
    Workspace {
        id: u64,
        filter: String,
    },
}

impl App {
    pub(super) fn clipboard_target(&self) -> Option<PasteTarget> {
        match &self.overlay {
            Overlay::None if self.fatal.is_none() => {
                if let Some(session) = self.resident.current()
                    && session
                        .interaction
                        .as_ref()
                        .is_some_and(|pending| pending.is_text() && !pending.submitted)
                {
                    return Some(PasteTarget::TextInteraction {
                        session: session.address(),
                        version: session.interaction_editor.version(),
                        cursor: session.interaction_editor.cursor(),
                        selection: session.interaction_editor.selection(),
                    });
                }
                (!self.has_interaction()).then(|| PasteTarget::Composer {
                    session: self.resident.current().map(Session::address),
                    version: self.composer.version(),
                    cursor: self.composer.cursor(),
                    selection: self.composer.selection(),
                })
            }
            Overlay::Palette { .. } if !self.has_interaction() && self.fatal.is_none() => {
                Some(PasteTarget::Composer {
                    session: self.resident.current().map(Session::address),
                    version: self.composer.version(),
                    cursor: self.composer.cursor(),
                    selection: self.composer.selection(),
                })
            }
            Overlay::Delegations {
                focus: super::TaskFocus::Composer,
                ..
            } => {
                if let Some(session) = self.inspected_session()
                    && session
                        .interaction
                        .as_ref()
                        .is_some_and(|pending| pending.is_text() && !pending.submitted)
                {
                    return Some(PasteTarget::TextInteraction {
                        session: session.address(),
                        version: session.interaction_editor.version(),
                        cursor: session.interaction_editor.cursor(),
                        selection: session.interaction_editor.selection(),
                    });
                }
                self.inspected_can_send()
                    .then(|| PasteTarget::TaskComposer {
                        target: self.task_inspector.target.clone(),
                        version: self.task_inspector.composer.version(),
                        cursor: self.task_inspector.composer.cursor(),
                        selection: self.task_inspector.composer.selection(),
                    })
            }
            Overlay::Files { browser, .. } => Some(PasteTarget::Files {
                id: browser.id,
                filter: browser.filter.clone(),
            }),
            Overlay::Workspace { picker, .. } => Some(PasteTarget::Workspace {
                id: picker.id,
                filter: picker
                    .creating
                    .clone()
                    .unwrap_or_else(|| picker.filter.clone()),
            }),
            _ => None,
        }
    }

    pub(super) fn paste_clipboard(&mut self) {
        let Some(target) = self.clipboard_target() else {
            return;
        };
        if matches!(target, PasteTarget::Composer { .. }) {
            self.composer
                .place_cursor(self.composer.cursor(), self.composer.selection().is_some());
        }
        self.spawn_msg(
            async move { Msg::ClipboardPasted(target, crate::clipboard::paste().await) },
        );
    }

    pub(super) fn on_clipboard_pasted(
        &mut self,
        target: PasteTarget,
        result: Result<PastePayload, String>,
    ) {
        // Do not paste into a different Session, draft, cursor or reopened picker.
        if self.clipboard_target().as_ref() != Some(&target) {
            return;
        }
        match result {
            Err(error) => self.notice(NoticeLevel::Error, error),
            Ok(PastePayload::Text(text)) => self.on_paste(&text),
            Ok(PastePayload::Paths(paths)) => match target {
                PasteTarget::Composer { .. } => {
                    self.overlay = Overlay::None;
                    self.insert_path_references(&paths);
                }
                PasteTarget::TaskComposer { .. } | PasteTarget::TextInteraction { .. } => {
                    let joined = paths
                        .iter()
                        .map(|path| path.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join(" ");
                    self.on_paste(&joined);
                }
                PasteTarget::Files { .. } if paths.len() == 1 => {
                    self.edit_file_filter(&paths[0].to_string_lossy())
                }
                PasteTarget::Files { .. } => self.notice(
                    NoticeLevel::Usage,
                    "Paste one path here, or close the browser to paste multiple files",
                ),
                PasteTarget::Workspace { .. } if paths.len() == 1 => {
                    self.edit_workspace_filter(&paths[0].to_string_lossy())
                }
                PasteTarget::Workspace { .. } => self.notice(
                    NoticeLevel::Usage,
                    "Paste a single directory path in the workspace switcher",
                ),
            },
        }
    }
}
