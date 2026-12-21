//! Builders for the selectors and the inline completion list: the
//! agents, inbox, workspace, model and reasoning pickers, approval prompt and
//! find bar each turn app state into one unified [`Sheet`].

mod approval;
mod completion;
mod inbox;
mod labels;
mod pickers;
mod rebind;
#[cfg(test)]
mod tests;
mod workspace;

use ratatui::text::Line;

use crate::app::{App, Overlay};
use crate::ui::blocks::plural;
use crate::ui::panel::{Cell, ColumnSpec, FooterItem, Row, Sheet, Tone, truncate};
use crate::ui::theme::Styles;

pub use completion::completion_sheet;
pub use labels::{agent_label, model_details, reasoning_description, reasoning_label};

pub(crate) use crate::app::overlay::{session_display_label, short_session_id};
pub(crate) use labels::{is_recent_session, relative_age, session_state_badge, storage_label};

/// Rows of the completion list that show at once.
const COMPLETION_ROWS: usize = 8;

/// Semantic state badge for a session row (`● paused`, `● running 1m`, `○ unloaded`, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StateBadge {
    pub glyph: &'static str,
    pub glyph_tone: Tone,
    pub label: String,
    pub text_tone: Tone,
}

/// The sheet for the current overlay; a pending interaction is one too, as it owns the keyboard.
pub fn sheet(app: &App, styles: Styles, width: u16, room: u16) -> Option<Sheet> {
    Some(match &app.overlay {
        Overlay::Confirm { title, lines, .. } => Sheet::new(title)
            .footer(vec![
                FooterItem::key("y", "confirm"),
                FooterItem::key("n/esc", "cancel"),
            ])
            .notes(
                lines
                    .iter()
                    .map(|line| Line::styled(format!("  {line}"), styles.text()))
                    .collect(),
            ),
        Overlay::Unconfirmed { mode, .. } => {
            use crate::app::unconfirmed::ReviewMode;
            if matches!(mode, ReviewMode::Edit(_)) {
                return None;
            }
            if app.dock.local_inputs.is_empty() {
                return Some(
                    Sheet::new("Local input confirmations")
                        .footer(vec![FooterItem::key("esc", "close")])
                        .notes(vec![Line::styled(
                            "  No unconfirmed input: every send was accepted",
                            styles.dim(),
                        )]),
                );
            }
            let selected = app.selected_local_input();
            let selected_idx = selected.and_then(|input| {
                app.dock
                    .local_inputs
                    .iter()
                    .position(|known| known.id == input.id)
            });
            let mut sheet = Sheet::new("Local input confirmations")
                .columns(vec![
                    ColumnSpec::left(8, 12, 42, 4),
                    ColumnSpec::right(12, 22, 60, 2),
                ])
                .rows(
                    app.dock
                        .local_inputs
                        .iter()
                        .map(|input| {
                            let status_tone = match input.status {
                                crate::app::unconfirmed::Status::Rejected => Tone::Failure,
                                _ => Tone::Warning,
                            };
                            Row::new(format!("tui-{}", input.id), "").cells(vec![
                                Cell::with_glyph(
                                    "● ",
                                    status_tone,
                                    input.status.label(),
                                    status_tone,
                                ),
                                Cell::new(
                                    format!(
                                        "{} · {}",
                                        short_session_id(input.target.session.agent_id.as_str()),
                                        short_session_id(input.target.session.session_id.as_str())
                                    ),
                                    Tone::Faint,
                                ),
                            ])
                        })
                        .collect(),
                )
                .selected(selected_idx)
                .status("Unconfirmed is not unsent; no automatic resend");

            if let Some(input) = selected {
                let mut notes = Vec::new();
                if mode.operation_id().is_some() {
                    notes.push(Line::styled(
                        format!("  Session {}", input.target.session.session_id),
                        styles.meta(),
                    ));
                }
                let text = if matches!(mode, ReviewMode::ResendEdited(_)) {
                    app.dock.unconfirmed_editor.text()
                } else {
                    input.entry.text()
                };
                notes.push(Line::styled(
                    format!("  › {}", truncate(text, 110).replace('\n', " ")),
                    styles.text(),
                ));
                sheet = sheet.notes(notes);
            }

            let rejected = selected
                .is_some_and(|input| input.status == crate::app::unconfirmed::Status::Rejected);
            let footer = match mode {
                ReviewMode::Resend(_) | ReviewMode::ResendEdited(_) if rejected => vec![
                    FooterItem::prompt("Rejected before acceptance", Tone::Warning),
                    FooterItem::key("y", "send as new"),
                    FooterItem::key("enter/esc", "cancel"),
                ],
                ReviewMode::Resend(_) | ReviewMode::ResendEdited(_) => vec![
                    FooterItem::prompt("May already be accepted (can duplicate)", Tone::Warning),
                    FooterItem::key("y", "resend"),
                    FooterItem::key("enter/esc", "cancel"),
                ],
                ReviewMode::Forget(_) => vec![
                    FooterItem::prompt("Forgetting does not cancel Host work", Tone::Warning),
                    FooterItem::key("y", "forget"),
                    FooterItem::key("enter/esc", "cancel"),
                ],
                _ => vec![
                    FooterItem::key("e", "edit"),
                    FooterItem::key("r", "resend"),
                    FooterItem::key("c", "copy"),
                    FooterItem::key("d", "forget"),
                    FooterItem::key("esc", "close"),
                ],
            };
            sheet.footer(footer)
        }
        Overlay::None => {
            if app.tasks_fallback_active() {
                return None;
            }
            return app
                .resident
                .current()
                .and_then(|session| approval::interaction_sheet_for(session, styles, width, room));
        }
        Overlay::PanelSwitcher(state) => Sheet::new("Local panels")
            .rows(
                state
                    .rows
                    .iter()
                    .map(|(key, label)| Row::new(key.slash_command(), label))
                    .collect(),
            )
            .selected(Some(state.list.selected))
            .footer(vec![
                FooterItem::key("↑↓", "select"),
                FooterItem::key("enter", "open"),
                FooterItem::key("esc/F6", "close"),
            ]),
        Overlay::Models(list) => pickers::models_sheet(app, &list.filter, list.selected, styles),
        Overlay::Network(list) => pickers::network_sheet(app, &list.filter, list.selected, styles),
        Overlay::Agents(list) => pickers::agents_sheet(app, &list.filter, list.selected, styles),
        Overlay::AgentRebind(state) => rebind::sheet(app, state, styles, width),
        Overlay::AgentDelete {
            name,
            agent_id,
            sessions,
            selected,
            ..
        } => Sheet::new(format!("Delete Agent: {name}"))
            .columns(vec![ColumnSpec::right(6, 22, 40, 3)])
            .status(format!(
                "Permanently delete Agent and {}",
                plural(sessions.len() as u64, "session")
            ))
            .body(vec![Line::styled(
                format!(
                    "  Agent {} · stored history will be deleted permanently",
                    short_session_id(agent_id.as_str())
                ),
                styles.failure(),
            )])
            .rows(
                sessions
                    .iter()
                    .map(|(id, title)| {
                        Row::new(title.clone(), "")
                            .tone(Tone::Failure)
                            .cells(vec![Cell::new(short_session_id(id.as_str()), Tone::Faint)])
                    })
                    .collect(),
            )
            .selected((!sessions.is_empty()).then_some(*selected))
            .notes(if sessions.is_empty() {
                vec![Line::styled(
                    "  No child sessions in the captured scope",
                    styles.dim(),
                )]
            } else {
                Vec::new()
            })
            .footer(vec![
                FooterItem::prompt("Permanent delete", Tone::Failure),
                FooterItem::key("↑↓", "review"),
                FooterItem::key("y", "delete scope"),
                FooterItem::key("esc", "cancel"),
            ]),
        Overlay::Reasoning { selected } => pickers::reasoning_sheet(app, *selected),
        Overlay::Workspace(picker) => {
            workspace::workspace_sheet(app, picker, picker.list.selected, styles)
        }
        Overlay::Find {
            query,
            matches,
            current,
        } => approval::find_sheet(query, matches.len(), *current),
        Overlay::Inbox {
            tab,
            target_scope,
            list,
            filtering,
            confirm_delete,
            ..
        } => inbox::inbox_sheet(
            app,
            tab,
            target_scope.as_ref(),
            &list.filter,
            *filtering,
            list.selected,
            confirm_delete.as_ref(),
            styles,
        ),
        // Inline completion popups float above the composer; full-screen views own main area.
        Overlay::Palette { .. }
        | Overlay::Files(_)
        | Overlay::Context { .. }
        | Overlay::SessionInfo { .. }
        | Overlay::Help(_)
        | Overlay::ExtensionView(_)
        | Overlay::PtyModal(_)
        | Overlay::PtyPasteConfirm { .. }
        | Overlay::Error { .. }
        | Overlay::Remote { .. }
        | Overlay::Diff(_)
        | Overlay::Tree(_)
        | Overlay::Usage(_)
        | Overlay::Mermaid(_) => return None,
    })
}
