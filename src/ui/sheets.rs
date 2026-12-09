//! Builders for the selectors and the inline completion list: the sessions,
//! agents, inbox, workspace, model and reasoning pickers, approval prompt and
//! find bar each turn app state into one unified [`Sheet`].

use std::path::Path;

use ratatui::text::{Line, Span};

use crate::app::commands::COMMANDS;
use crate::app::overlay::{
    self, SessionScope, matching_models, session_label, short_session_id, workspace_name,
};
use crate::app::{App, Overlay, Session};
use crate::transcript::Block;
use minicore_host_core::{InteractionRequestData, ModelDescription, ProviderApi, SessionSummary};
use minicore_host_protocol::{
    AgentLifecycle, PauseReason, ReasoningPreference, Residency, SessionStatus, StorageMode,
    Timestamp, TurnOutcome,
};
use minicore_host_runtime::tools::ToolInputAnswerKind;

use super::blocks::plural;
use super::panel::{
    Cell, ColumnSpec, FilterBar, FooterItem, Kind, Row, Sheet, TabItem, Tone, body_lines,
    elide_path_left, truncate,
};
use super::theme::Styles;

/// Rows of the completion list that show at once.
const COMPLETION_ROWS: usize = 8;

/// The sheet for the current overlay; a pending interaction is one too, as it owns the keyboard.
pub fn sheet(app: &App, styles: Styles) -> Option<Sheet> {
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
            if app.local_inputs.is_empty() {
                return Some(
                    Sheet::new("Local input confirmations")
                        .footer(vec![FooterItem::key("esc", "close")])
                        .notes(vec![Line::styled(
                            "  No unconfirmed input: every send was accepted",
                            styles.dim(),
                        )]),
                );
            }
            let selected_idx = app.selected_local_input().and_then(|input| {
                app.local_inputs
                    .iter()
                    .position(|known| known.id == input.id)
            });
            let mut sheet = Sheet::new("Local input confirmations")
                .columns(vec![
                    ColumnSpec::left(8, 12, 42, 4),
                    ColumnSpec::right(12, 22, 60, 2),
                ])
                .rows(
                    app.local_inputs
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

            if let Some(input) = app.selected_local_input() {
                sheet = sheet.notes(vec![Line::styled(
                    format!("  › {}", truncate(input.entry.text(), 110)),
                    styles.text(),
                )]);
            }

            let rejected = app
                .selected_local_input()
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
        Overlay::None => return interaction_sheet(app, styles),
        Overlay::Sessions {
            filter,
            selected,
            rows,
            scope,
            renaming,
        } => {
            let state = SessionsState {
                filter,
                selected: *selected,
                scope: *scope,
                renaming: renaming.as_ref(),
            };
            sessions_sheet(app, rows, &state, styles)
        }
        Overlay::Models { filter, selected } => models_sheet(app, filter, *selected, styles),
        Overlay::Network { filter, selected } => network_sheet(app, filter, *selected, styles),
        Overlay::Agents { filter, selected } => agents_sheet(app, filter, *selected, styles),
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
        Overlay::Reasoning { selected } => reasoning_sheet(app, *selected),
        Overlay::Workspace { selected, picker } => workspace_sheet(app, picker, *selected, styles),
        Overlay::Find {
            query,
            matches,
            current,
        } => find_sheet(query, matches.len(), *current),
        Overlay::Inbox {
            tab,
            target_scope,
            filter,
            filtering,
            selected,
            confirm_delete,
            ..
        } => inbox_sheet(
            app,
            tab,
            target_scope.as_ref(),
            filter,
            *filtering,
            *selected,
            confirm_delete.as_ref(),
            styles,
        ),
        // Inline completion popups float above the composer; full-screen views own main area.
        Overlay::Palette { .. }
        | Overlay::Files { .. }
        | Overlay::Delegations { .. }
        | Overlay::Context { .. }
        | Overlay::SessionInfo { .. }
        | Overlay::Help { .. }
        | Overlay::Error { .. }
        | Overlay::Remote { .. }
        | Overlay::Diff(_)
        | Overlay::Tree(_)
        | Overlay::Usage(_)
        | Overlay::Mermaid(_) => return None,
    })
}

/// Hotkey badges shown at the right edge of high-frequency slash commands.
fn command_hotkey(name: &str) -> Option<&'static str> {
    match name {
        "tasks" => Some("ctrl+b"),
        "sessions" => Some("ctrl+r"),
        "model" => Some("ctrl+l"),
        "reasoning" => Some("shift+tab"),
        "help" => Some("f1"),
        "unconfirmed" => Some("f8"),
        _ => None,
    }
}

/// Builds the lightweight semi-popup [`Sheet`] for `/` commands and `@` file
/// mentions, rendered directly above the pinned composer.
pub fn completion_sheet(app: &App, styles: Styles) -> Option<Sheet> {
    match &app.overlay {
        Overlay::Palette { selected } => {
            if app.template_query().is_some() {
                let rows: Vec<Row> = app
                    .palette_rows()
                    .into_iter()
                    .map(|(name, detail)| Row::new(name, detail))
                    .collect();
                let sheet = Sheet::new("Prompt templates")
                    .kind(Kind::Column)
                    .max_rows(COMPLETION_ROWS)
                    .status(plural(rows.len() as u64, "template"))
                    .footer(vec![
                        FooterItem::key("↑↓", "select"),
                        FooterItem::key("tab/enter", "fill"),
                        FooterItem::key("esc", "close"),
                    ]);
                return Some(if rows.is_empty() {
                    sheet.notes(vec![Line::styled("  No matching templates", styles.dim())])
                } else {
                    sheet.rows(rows).selected(Some(*selected))
                });
            }
            if let Some((cmd, _)) = app.palette_arg() {
                let current = app.current_value(cmd);
                let items = app.palette_rows();
                let rows: Vec<Row> = items
                    .into_iter()
                    .map(|(value, detail)| {
                        let is_current = current.as_deref() == Some(value.as_str());
                        Row::new(value, detail).mark(is_current)
                    })
                    .collect();
                let mut sheet = Sheet::new(format!("/{cmd}"))
                    .kind(Kind::Column)
                    .max_rows(COMPLETION_ROWS)
                    .status(plural(rows.len() as u64, "choice"))
                    .footer(vec![
                        FooterItem::key("↑↓", "select"),
                        FooterItem::key("tab", "fill"),
                        FooterItem::key("enter", "run"),
                        FooterItem::key("pgup/pgdn", "page"),
                        FooterItem::key("esc", "close"),
                    ]);
                if rows.is_empty() {
                    sheet = sheet.notes(vec![Line::styled("  No matching value", styles.dim())]);
                } else {
                    sheet = sheet.rows(rows).selected(Some(*selected));
                }
                return Some(sheet);
            }
            let query = app.palette_query()?;
            let matched = crate::app::commands::filter(query, &app.templates);
            let total = COMMANDS.len()
                + if query.is_empty() {
                    0
                } else {
                    app.templates
                        .iter()
                        .filter(|template| !crate::app::commands::is_builtin(&template.name))
                        .count()
                };
            let rows: Vec<Row> = matched
                .into_iter()
                .map(|command| {
                    let badge = match (
                        app.current_value(command.name),
                        command_hotkey(command.name),
                    ) {
                        (Some(val), Some(key)) => format!("● {val} · {key}"),
                        (Some(val), None) => format!("● {val}"),
                        (None, Some(key)) => key.to_owned(),
                        (None, None) => String::new(),
                    };
                    Row::new(format!("/{}", command.name), command.description)
                        .args(command.args)
                        .badge(badge)
                })
                .collect();
            let status = if rows.len() == total {
                plural(total as u64, "command")
            } else {
                format!("{} of {total}", rows.len())
            };
            let mut sheet = Sheet::new("Commands")
                .kind(Kind::Column)
                .max_rows(COMPLETION_ROWS)
                .status(status)
                .footer(vec![
                    FooterItem::key("↑↓", "select"),
                    FooterItem::key("tab", "complete"),
                    FooterItem::key("enter", "run"),
                    FooterItem::key("pgup/pgdn", "page"),
                    FooterItem::key("esc", "close"),
                ]);
            if rows.is_empty() {
                sheet = sheet.notes(vec![Line::styled(
                    "  No matching command · enter sends as prompt",
                    styles.dim(),
                )]);
            } else {
                sheet = sheet.rows(rows).selected(Some(*selected));
            }
            Some(sheet)
        }
        Overlay::Files { selected, browser } => {
            let matching = browser.rows();
            let total = matching.len();
            let first = crate::app::picker::window(*selected, total, COMPLETION_ROWS).start;
            // A directory is wider than a file label; keep this column stable
            // while scrolling without allocating off-screen rows.
            let kind_width = if browser.rows().next().is_some_and(|entry| !entry.is_file) {
                6
            } else {
                4
            };
            let rows: Vec<Row> = matching
                .skip(first)
                .take(COMPLETION_ROWS)
                .map(|entry| {
                    let (label, kind_label, kind_tone) = if entry.is_file {
                        (entry.name.clone(), "file", Tone::Faint)
                    } else {
                        (format!("{}/", entry.name), "folder", Tone::Dim)
                    };
                    Row::new(label, "").cells(vec![Cell::new(kind_label, kind_tone)])
                })
                .collect();
            let status = if browser.pending.is_some() {
                "Loading…".into()
            } else {
                plural(total as u64, "item")
            };
            let dir_display = crate::app::workspace::display_path(&browser.directory);
            let mut footer = vec![
                FooterItem::key("↑↓", "select"),
                FooterItem::key("enter/tab", "open or insert"),
            ];
            if !browser.filter.is_empty() {
                footer.push(FooterItem::key("ctrl+u", "clear"));
            }
            footer.push(FooterItem::key("esc", "close"));

            let mut sheet = Sheet::new("Files")
                .columns(vec![ColumnSpec::right(kind_width, kind_width, 32, 3)])
                .max_rows(COMPLETION_ROWS)
                .status(status)
                .filter_bar(FilterBar::filter(&browser.filter, true))
                .body(vec![Line::from(vec![
                    Span::styled("  Dir ", styles.meta()),
                    Span::styled(elide_path_left(&dir_display, 72), styles.dim()),
                ])])
                .footer(footer);
            let note = if let Some(error) = &browser.error {
                Some((error.as_str(), styles.failure()))
            } else if Path::new(&browser.filter).is_absolute() {
                Some(("Enter to open this path", styles.dim()))
            } else if total == 0 && browser.pending.is_none() {
                Some((
                    "No matching entries · type an absolute path to jump",
                    styles.dim(),
                ))
            } else {
                None
            };
            if let Some((note, style)) = note {
                sheet = sheet.notes(vec![Line::styled(
                    format!("  {}", crate::wrap::sanitize(note)),
                    style,
                )]);
            }
            Some(
                sheet
                    .windowed_rows(rows, first, total)
                    .selected((total > 0).then_some(*selected)),
            )
        }
        Overlay::Delegations {
            focus: crate::app::TaskFocus::Composer,
            ..
        } if app.task_palette_open() => {
            let selected = app.task_inspector.slash_selected;
            if let Some((cmd, _)) = app.task_palette_arg() {
                let current = app.task_current_value(cmd);
                let items = app.task_palette_rows();
                let rows: Vec<Row> = items
                    .into_iter()
                    .map(|(value, detail)| {
                        let is_current = current.as_deref() == Some(value.as_str());
                        Row::new(value, detail).mark(is_current)
                    })
                    .collect();
                let mut sheet = Sheet::new(format!("/{cmd} (task)"))
                    .kind(Kind::Column)
                    .max_rows(COMPLETION_ROWS)
                    .status(plural(rows.len() as u64, "choice"))
                    .footer(vec![
                        FooterItem::key("↑↓", "select"),
                        FooterItem::key("tab", "fill"),
                        FooterItem::key("enter", "run"),
                        FooterItem::key("esc", "close"),
                    ]);
                if rows.is_empty() {
                    sheet = sheet.notes(vec![Line::styled("  No matching value", styles.dim())]);
                } else {
                    sheet = sheet.rows(rows).selected(Some(selected));
                }
                return Some(sheet);
            }
            let query = app.task_palette_query()?;
            let matched = crate::app::commands::filter_task(query);
            let total = crate::app::commands::task_commands().len();
            let rows: Vec<Row> = matched
                .into_iter()
                .map(|command| {
                    let badge = app
                        .task_current_value(command.name)
                        .map(|val| format!("● {val}"))
                        .unwrap_or_default();
                    Row::new(format!("/{}", command.name), command.description)
                        .args(command.args)
                        .badge(badge)
                })
                .collect();
            let status = if rows.len() == total {
                plural(total as u64, "command")
            } else {
                format!("{} of {total}", rows.len())
            };
            let mut sheet = Sheet::new("Task Commands")
                .kind(Kind::Column)
                .max_rows(COMPLETION_ROWS)
                .status(status)
                .footer(vec![
                    FooterItem::key("↑↓", "select"),
                    FooterItem::key("tab", "complete"),
                    FooterItem::key("enter", "run"),
                    FooterItem::key("esc", "close"),
                ]);
            if rows.is_empty() {
                sheet = sheet.notes(vec![Line::styled(
                    "  No matching task command · Esc closes popup",
                    styles.dim(),
                )]);
            } else {
                sheet = sheet.rows(rows).selected(Some(selected));
            }
            Some(sheet)
        }
        _ => None,
    }
}

/// The sessions picker's own state, as the sheet shows it.
struct SessionsState<'a> {
    filter: &'a str,
    selected: usize,
    scope: SessionScope,
    /// The title being typed, when a rename is under way.
    renaming: Option<&'a (minicore_host_protocol::SessionRef, String)>,
}

fn sessions_sheet(
    app: &App,
    rows: &[minicore_host_protocol::SessionRef],
    state: &SessionsState,
    styles: Styles,
) -> Sheet {
    let SessionsState {
        filter,
        selected,
        scope,
        renaming,
    } = *state;
    let foreground = app.resident.current().map(Session::address);
    let now = jiff::Timestamp::now().as_second();
    if let Some((target, title)) = renaming {
        let name = app
            .session_summary(target)
            .map(session_label)
            .unwrap_or_else(|| short_session_id(target.session_id.as_str()));
        return Sheet::new("Rename Session")
            .status(name)
            .input(title, "enter new title…")
            .footer(vec![
                FooterItem::key("enter", "save"),
                FooterItem::key("esc", "cancel"),
            ]);
    }

    let catalog = app.picker_session_rows(rows);
    let counts = app.count_picker_sessions(&catalog);
    let effective_scope = if !counts.has_multi_workspace && scope == SessionScope::Workspace {
        SessionScope::All
    } else {
        scope
    };
    let shown = app.filter_picker_sessions(&catalog, effective_scope, filter);
    let workspace = app.workspace.to_string_lossy();

    let status = if shown.len() == counts.total && effective_scope == SessionScope::All {
        plural(counts.total as u64, "session")
    } else {
        format!("{} of {}", shown.len(), counts.total)
    };

    let mut tabs = vec![
        TabItem::new(
            0,
            format!("All ({})", counts.total),
            effective_scope == SessionScope::All,
        ),
        TabItem::new(
            1,
            format!("Running ({})", counts.running),
            effective_scope == SessionScope::Running,
        ),
    ];
    if counts.has_multi_workspace {
        let ws_short = app
            .workspace
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workspace".to_owned());
        tabs.push(TabItem::new(
            2,
            format!("{} ({})", truncate(&ws_short, 16), counts.same_workspace),
            effective_scope == SessionScope::Workspace,
        ));
    }

    let prefixes = session_tree_prefixes(&shown);
    let list = shown
        .iter()
        .zip(prefixes)
        .map(|(info, prefix)| {
            let target = overlay::session_target(info);
            let current = foreground.as_ref() == Some(&target);
            let live = app.resident.find(&target);
            let state_badge = Some(session_state_badge(live, info));
            let context = RowContext {
                agent: Some(agent_label(app, &info.agent_id)),
                state: state_badge,
                current,
                running: app.session_is_running(info),
                other_workspace: info
                    .workspace
                    .as_ref()
                    .is_some_and(|value| value.path != workspace),
            };
            session_row(info, &context, now).prefix(prefix)
        })
        .collect::<Vec<_>>();

    let clamped_selected =
        (!shown.is_empty()).then_some(selected.min(shown.len().saturating_sub(1)));
    let notes = match clamped_selected.and_then(|idx| shown.get(idx)) {
        None if effective_scope == SessionScope::Running && filter.is_empty() => {
            vec![Line::styled("  No running sessions", styles.dim())]
        }
        None => vec![Line::styled("  No sessions found", styles.dim())],
        Some(info) => session_preview(app, info, styles),
    };

    let mut footer = Vec::new();
    if !shown.is_empty() {
        footer.push(FooterItem::key("enter", "open"));
        footer.push(FooterItem::key("ctrl+n", "rename"));
        footer.push(FooterItem::key("ctrl+d", "delete"));
    }
    footer.push(FooterItem::key("tab", "scope"));
    if !filter.is_empty() {
        footer.push(FooterItem::key("ctrl+u", "clear"));
    }
    footer.push(FooterItem::key("esc", "close"));

    Sheet::new("Sessions")
        .status(status)
        .filter_bar(FilterBar::filter(filter, true))
        .tabs(tabs)
        .columns(vec![
            // Col 0: Semantic state (`● paused`, `● running 1m`, `○ unloaded`, `○ idle`)
            ColumnSpec::left(6, 16, 46, 4),
            // Col 1: Agent name
            ColumnSpec::left(4, 14, 62, 2),
            // Col 2: Other workspace badge (`◆ demo-infra`, auto-collapses when none)
            ColumnSpec::left(4, 16, 90, 1),
            // Col 3: Pinned faint 6-char short ID for unambiguous disambiguation
            ColumnSpec::left(6, 6, 0, ColumnSpec::PINNED),
            // Col 4: Relative age (`now`, `1m`, `3h`)
            ColumnSpec::right(3, 4, 34, 3),
        ])
        .rows(list)
        .selected(clamped_selected)
        .notes(notes)
        .notes_height(2)
        .footer(footer)
}

fn models_sheet(app: &App, filter: &str, selected: usize, styles: Styles) -> Sheet {
    let current = app.model_id();
    let models = app.selectable_models();
    let shown = matching_models(&models, filter);
    let status = if shown.len() == models.len() {
        plural(models.len() as u64, "model")
    } else {
        format!("{} of {}", shown.len(), models.len())
    };
    let rows = shown
        .iter()
        .map(|model| {
            let prov = provider(model)
                .map(|p| Cell::new(p, Tone::Dim))
                .unwrap_or_else(Cell::empty);
            let ctx = Cell::new(
                format!("{} ctx", super::format_tokens(model.context_window)),
                Tone::Plain,
            );
            let caps = model_capabilities(model);
            Row::new(model.model.to_string(), "")
                .mark(Some(model.model.as_str()) == current)
                .cells(vec![prov, ctx, Cell::new(caps, Tone::Faint)])
        })
        .collect::<Vec<_>>();

    let clamped = (!shown.is_empty()).then_some(selected.min(shown.len().saturating_sub(1)));
    let notes = match clamped.and_then(|idx| shown.get(idx)) {
        Some(model) => {
            let api = app
                .providers
                .iter()
                .find(|provider| provider.name == model.provider)
                .map(|provider| match provider.api {
                    ProviderApi::Responses => "responses",
                    ProviderApi::ChatCompletions => "chat",
                    ProviderApi::Agy => "agy",
                });
            let levels: Vec<&str> = model
                .supported_reasoning
                .iter()
                .map(|l| reasoning_label(*l))
                .collect();
            let mut parts = Vec::new();
            if let Some(api) = api {
                parts.push(format!("API {api}"));
            }
            if !levels.is_empty() {
                if let Some(default_reasoning) = model.default_reasoning {
                    parts.push(format!(
                        "Reasoning {} (default {})",
                        levels.join(", "),
                        reasoning_label(default_reasoning)
                    ));
                } else {
                    parts.push(format!("Reasoning {}", levels.join(", ")));
                }
            }
            if model.supports_tools {
                parts.push("Tools".to_owned());
            }
            if model.web_search.is_some() {
                parts.push("Web search".to_owned());
            }
            vec![Line::styled(
                format!("  {}", parts.join(" · ")),
                styles.meta(),
            )]
        }
        None => vec![Line::styled("  No matching models", styles.dim())],
    };

    let mut footer = Vec::new();
    if !shown.is_empty() {
        footer.push(FooterItem::key("enter", "select"));
    }
    if !filter.is_empty() {
        footer.push(FooterItem::key("ctrl+u", "clear"));
    }
    footer.push(FooterItem::key("esc", "close"));

    Sheet::new("Models")
        .status(status)
        .filter_bar(FilterBar::filter(filter, true))
        .columns(vec![
            // Provider (auto-collapses when model names carry no `provider/` prefix)
            ColumnSpec::left(4, 16, 70, 1),
            // Context window (`372k ctx`, `1M ctx`)
            ColumnSpec::right(7, 10, 38, 4),
            // Capabilities (`reasoning · web`)
            ColumnSpec::left(5, 18, 60, 2),
        ])
        .rows(rows)
        .selected(clamped)
        .notes(notes)
        .footer(footer)
}

fn network_sheet(app: &App, filter: &str, selected: usize, styles: Styles) -> Sheet {
    let all = app.network_choices();
    let shown = overlay::matching_networks(&all, filter);
    let effective = app.effective_network();
    let default_name = app.model_default_network();
    let has_override = app.has_network_override();
    let title = match app.current_provider_name() {
        Some(provider) => format!("Network · {provider}"),
        None => "Network".to_owned(),
    };

    let status = if shown.len() == all.len() {
        plural(all.len() as u64, "network")
    } else {
        format!("{} of {}", shown.len(), all.len())
    };

    let rows: Vec<Row> = shown
        .iter()
        .map(|choice| {
            let is_active = choice.name == effective;
            let is_default = choice.name == default_name;
            let desc = choice
                .description
                .as_deref()
                .or(choice.proxy.as_deref())
                .unwrap_or("Configured outbound profile");
            let tag_cell = if !choice.available {
                Cell::with_glyph("✕ ", Tone::Failure, "unavailable", Tone::Failure)
            } else if is_active && has_override {
                Cell::with_glyph("● ", Tone::Accent, "override", Tone::Accent)
            } else if is_default {
                Cell::new("default", Tone::Faint)
            } else if choice.proxy.is_some() && choice.description.is_some() {
                Cell::new(
                    truncate(choice.proxy.as_deref().unwrap_or_default(), 28),
                    Tone::Faint,
                )
            } else {
                Cell::empty()
            };
            let row_tone = if !choice.available {
                Tone::Dim
            } else if is_active {
                Tone::Accent
            } else {
                Tone::Plain
            };
            Row::new(choice.name.clone(), "")
                .mark(is_active)
                .tone(row_tone)
                .cells(vec![Cell::new(desc, Tone::Dim), tag_cell])
        })
        .collect();

    let clamped = (!shown.is_empty()).then_some(selected.min(shown.len().saturating_sub(1)));
    let notes = match clamped.and_then(|idx| shown.get(idx)) {
        Some(choice) => {
            let mut summary_parts = vec![choice.name.clone()];
            if let Some(desc) = &choice.description {
                summary_parts.push(desc.clone());
            }
            if !choice.available {
                summary_parts.push("unavailable".to_owned());
            } else if choice.name == effective {
                summary_parts.push(if has_override {
                    "active (override)".to_owned()
                } else {
                    "active (default)".to_owned()
                });
            } else if choice.name == default_name {
                summary_parts.push("provider default".to_owned());
            }

            let (detail, detail_style) = if let Some(reason) = &choice.unavailable_reason {
                (reason.clone(), styles.failure())
            } else if choice.is_direct {
                (
                    "OS system + webpki roots · no proxy".to_owned(),
                    styles.dim(),
                )
            } else {
                let mut facts = Vec::new();
                if let Some(proxy) = &choice.proxy {
                    facts.push(format!("proxy {proxy}"));
                } else {
                    facts.push("no proxy".to_owned());
                }
                if let Some(no_proxy) = &choice.no_proxy {
                    facts.push(format!("no_proxy {no_proxy}"));
                }
                if choice.has_ca_cert {
                    facts.push("custom CA".to_owned());
                }
                if let Some(ms) = choice.connect_timeout_ms {
                    facts.push(format!("timeout {ms}ms"));
                }
                (facts.join(" · "), styles.dim())
            };
            vec![
                Line::styled(format!("  {}", summary_parts.join(" · ")), styles.meta()),
                Line::styled(format!("  {detail}"), detail_style),
            ]
        }
        None => vec![Line::styled("  No matching networks", styles.dim())],
    };

    let mut footer = Vec::new();
    if !shown.is_empty() {
        footer.push(FooterItem::key("enter", "select"));
    }
    if !filter.is_empty() {
        footer.push(FooterItem::key("ctrl+u", "clear"));
    }
    footer.push(FooterItem::key("esc", "close"));

    Sheet::new(title)
        .status(status)
        .filter_bar(FilterBar::filter(filter, true))
        .columns(vec![
            // Description (or proxy fallback)
            ColumnSpec::left(10, 44, 42, 3),
            // Role / endpoint badge (`● override`, `default`, or proxy summary)
            ColumnSpec::right(7, 28, 60, 2),
        ])
        .rows(rows)
        .selected(clamped)
        .notes(notes)
        .notes_height(2)
        .footer(footer)
}

fn model_capabilities(model: &ModelDescription) -> String {
    let mut caps = Vec::new();
    if model
        .supported_reasoning
        .iter()
        .any(|r| !matches!(r, ReasoningPreference::Disabled))
    {
        caps.push("reasoning");
    }
    if model.web_search.is_some() {
        caps.push("web");
    }
    if caps.is_empty() && model.supports_tools {
        caps.push("tools");
    }
    caps.join(" · ")
}

/// The provider key from the Host catalog, falling back to a `provider/model` prefix.
fn provider(model: &ModelDescription) -> Option<&str> {
    (!model.provider.is_empty())
        .then_some(model.provider.as_str())
        .or_else(|| model.model.as_str().split_once('/').map(|(name, _)| name))
}

/// The full reference and the context window, as the model note shows them.
pub fn model_details(model: &ModelDescription) -> String {
    format!(
        "{} · {} context",
        model.model,
        super::format_tokens(model.context_window)
    )
}

pub fn reasoning_label(level: ReasoningPreference) -> &'static str {
    match level {
        ReasoningPreference::Auto => "auto",
        ReasoningPreference::Disabled => "disabled",
        ReasoningPreference::Low => "low",
        ReasoningPreference::Medium => "medium",
        ReasoningPreference::High => "high",
        ReasoningPreference::XHigh => "xhigh",
        ReasoningPreference::Max => "max",
        ReasoningPreference::Ultra => "ultra",
    }
}

pub fn agent_label(app: &App, id: &minicore_host_protocol::AgentId) -> String {
    let Some(agent) = app.agents.iter().find(|agent| &agent.id == id) else {
        return short_session_id(id.as_str()).to_owned();
    };
    if app
        .agents
        .iter()
        .filter(|other| other.name == agent.name)
        .count()
        > 1
    {
        format!("{} ({})", agent.name, short_session_id(id.as_str()))
    } else {
        agent.name.clone()
    }
}

fn agents_sheet(app: &App, filter: &str, selected: usize, styles: Styles) -> Sheet {
    let agents = overlay::matching_agents(&app.agents, filter);
    let status = if agents.len() == app.agents.len() {
        plural(app.agents.len() as u64, "agent")
    } else {
        format!("{} of {}", agents.len(), app.agents.len())
    };
    let rows = agents
        .iter()
        .map(|agent| {
            let (glyph, g_tone, state, text_tone) = match agent.lifecycle {
                AgentLifecycle::Creating => ("● ", Tone::Accent, "creating", Tone::Dim),
                AgentLifecycle::Active => ("● ", Tone::Success, "active", Tone::Dim),
                AgentLifecycle::Stopping => ("● ", Tone::Warning, "stopping", Tone::Warning),
                AgentLifecycle::Stopped => ("○ ", Tone::Faint, "stopped", Tone::Faint),
                AgentLifecycle::Retiring => ("● ", Tone::Warning, "retiring", Tone::Warning),
                AgentLifecycle::Retired => ("○ ", Tone::Faint, "retired", Tone::Faint),
            };
            let role = agent.role.trim();
            let role_cell = if !agent.source.is_native() {
                let tag = if role.is_empty() {
                    agent.source.as_str().to_owned()
                } else {
                    format!("{} · {role}", agent.source.as_str())
                };
                Cell::new(tag, Tone::Accent)
            } else if role.is_empty() {
                Cell::empty()
            } else {
                Cell::new(role, Tone::Dim)
            };
            Row::new(agent_label(app, &agent.id), "")
                .mark(app.current_agent_id() == Some(&agent.id))
                .cells(vec![
                    role_cell,
                    Cell::with_glyph(glyph, g_tone, state, text_tone),
                    Cell::new(plural(agent.sessions.len() as u64, "session"), Tone::Faint),
                ])
        })
        .collect();

    let clamped = (!agents.is_empty()).then_some(selected.min(agents.len().saturating_sub(1)));
    let notes = clamped
        .and_then(|idx| agents.get(idx))
        .map(|agent| {
            let mut facts = Vec::new();
            if !agent.source.is_native() {
                facts.push(format!("Source {}", agent.source.as_str()));
            }
            let role = agent.role.trim();
            if !role.is_empty() {
                facts.push(format!("Role {role}"));
            }
            facts.push(format!("Storage {}", storage_label(agent.mode)));
            if let Some(def_id) = &agent.default_session_id {
                let def_label = agent
                    .sessions
                    .iter()
                    .find(|s| &s.id == def_id)
                    .map(|s| truncate(session_label(s), 28))
                    .unwrap_or_else(|| short_session_id(def_id.as_str()).to_owned());
                facts.push(format!("Default {def_label}"));
            }
            facts.push(format!("id {}", short_session_id(agent.id.as_str())));

            let mut notes = vec![Line::styled(
                format!("  {}", facts.join(" · ")),
                styles.meta(),
            )];
            if agent.metadata_saving {
                notes.push(Line::styled("  Saving Agent metadata", styles.dim()));
            }
            if let Some(error) = &agent.metadata_fault {
                notes.push(Line::styled(
                    format!("  Agent metadata save failed: {error}"),
                    styles.failure(),
                ));
            }
            if let Some(deletion) = &agent.deletion {
                use minicore_host_protocol::DataDeletion;
                let (text, style) = match deletion {
                    DataDeletion::Pending {} => ("  Deleting Agent data".into(), styles.dim()),
                    DataDeletion::Deleted {} => ("  Agent data deleted".into(), styles.dim()),
                    DataDeletion::Reclaimed {} => ("  Agent memory reclaimed".into(), styles.dim()),
                    DataDeletion::NotAttempted {} => {
                        ("  Agent data deletion not attempted".into(), styles.dim())
                    }
                    DataDeletion::Failed { error } => (
                        format!("  Agent data deletion failed: {error}"),
                        styles.failure(),
                    ),
                };
                notes.push(Line::styled(text, style));
            }
            notes
        })
        .unwrap_or_else(|| vec![Line::styled("  No matching agents", styles.dim())]);

    let mut footer = Vec::new();
    if !agents.is_empty() {
        footer.push(FooterItem::key("enter", "select"));
        footer.push(FooterItem::key("ctrl+d", "delete"));
    }
    if !filter.is_empty() {
        footer.push(FooterItem::key("ctrl+u", "clear"));
    }
    footer.push(FooterItem::key("esc", "close"));

    let max_agent_notes = if agents.iter().any(|agent| {
        agent.metadata_saving || agent.metadata_fault.is_some() || agent.deletion.is_some()
    }) {
        2
    } else {
        1
    };

    Sheet::new("Agents")
        .status(status)
        .filter_bar(FilterBar::filter(filter, true))
        .columns(vec![
            // Role (auto-collapses if no agents declare one)
            ColumnSpec::left(6, 22, 64, 2),
            // Semantic lifecycle state (`● active`, `○ stopped`)
            ColumnSpec::left(8, 11, 40, 4),
            // Session count (`12 sessions`)
            ColumnSpec::right(9, 12, 52, 3),
        ])
        .rows(rows)
        .selected(clamped)
        .notes(notes)
        .notes_height(max_agent_notes)
        .footer(footer)
}

pub(crate) fn storage_label(mode: StorageMode) -> &'static str {
    match mode {
        StorageMode::Memory => "memory",
        StorageMode::Persistent => "persistent",
    }
}

fn reasoning_sheet(app: &App, selected: usize) -> Sheet {
    let current = app.reasoning();
    let rows: Vec<Row> = app
        .reasoning_levels()
        .iter()
        .map(|level| {
            Row::new(reasoning_label(*level), "")
                .mark(Some(*level) == current)
                .cells(vec![Cell::new(reasoning_description(*level), Tone::Dim)])
        })
        .collect();
    let status = plural(rows.len() as u64, "level");
    Sheet::new("Reasoning")
        .status(status)
        .columns(vec![ColumnSpec::right(10, 28, 36, 3)])
        .rows(rows)
        .selected((!app.reasoning_levels().is_empty()).then_some(selected))
        .footer(vec![
            FooterItem::key("enter", "select"),
            FooterItem::key("shift+tab", "cycle"),
            FooterItem::key("esc", "close"),
        ])
}

pub fn reasoning_description(level: ReasoningPreference) -> &'static str {
    match level {
        ReasoningPreference::Auto => "Model default",
        ReasoningPreference::Disabled => "No reasoning",
        ReasoningPreference::Low => "Light reasoning",
        ReasoningPreference::Medium => "Moderate reasoning",
        ReasoningPreference::High => "Deep reasoning",
        ReasoningPreference::XHigh => "Extra-high reasoning",
        ReasoningPreference::Max => "Maximum reasoning",
        ReasoningPreference::Ultra => "Beyond maximum reasoning",
    }
}

fn workspace_sheet(
    app: &App,
    picker: &crate::app::workspace::WorkspacePicker,
    selected: usize,
    styles: Styles,
) -> Sheet {
    use crate::app::workspace::{WorkspaceRow, display_path, looks_like_path};

    let active = app.active_workspace_path();
    let browsing_label = if picker.directory.is_empty() {
        "—".to_owned()
    } else {
        display_path(&picker.directory)
    };
    let mut header_spans = vec![
        Span::styled("  Dir ", styles.meta()),
        Span::styled(elide_path_left(&browsing_label, 58), styles.text()),
    ];
    if let Some(cur) = active
        && cur != picker.directory
    {
        let cur_name = Path::new(cur)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| elide_path_left(&display_path(cur), 20));
        header_spans.push(Span::styled(" · Current ", styles.meta()));
        header_spans.push(Span::styled(truncate(&cur_name, 20), styles.accent()));
    }
    let mut body = vec![Line::from(header_spans)];

    if let Some(name) = &picker.creating {
        body.push(Line::from(vec![
            Span::styled("  New folder: ", styles.accent()),
            Span::styled(crate::wrap::sanitize(name).into_owned(), styles.text()),
            Span::styled("▌", styles.accent()),
        ]));
        let mut sheet = Sheet::new("Workspace · New folder")
            .body(body)
            .status(if picker.pending.is_some() {
                "Creating…".to_owned()
            } else {
                "mkdir".to_owned()
            })
            .footer(vec![
                FooterItem::key("enter", "create"),
                FooterItem::key("esc", "cancel"),
            ]);
        if let Some(error) = &picker.error {
            sheet = sheet.notes(vec![Line::styled(
                format!("  {}", crate::wrap::sanitize(error)),
                styles.failure(),
            )]);
        }
        return sheet;
    }

    let entries = picker.rows();
    let total = entries.len();
    let selected = selected.min(total.saturating_sub(1));
    let window = crate::app::picker::window(selected, total, COMPLETION_ROWS);
    let current_cell = || {
        if active == Some(picker.directory.as_str()) {
            Cell::with_glyph("● ", Tone::Accent, "current", Tone::Dim)
        } else {
            Cell::new("select dir", Tone::Dim)
        }
    };
    // Only the first row's current-directory cell can exceed six columns.
    let kind_width = if matches!(entries.first(), Some(WorkspaceRow::CurrentDir(_))) {
        current_cell().display_width()
    } else {
        6
    };
    let rows = entries[window.clone()]
        .iter()
        .map(|row| {
            let (label, args, kind_cell) = match row {
                WorkspaceRow::CurrentDir(path) => {
                    let name = Path::new(path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(path);
                    (format!(". ({name})"), String::new(), current_cell())
                }
                WorkspaceRow::ParentDir(_) => (
                    "../".into(),
                    String::new(),
                    Cell::new("parent", Tone::Faint),
                ),
                WorkspaceRow::Folder(entry) => (
                    format!("{}/", entry.name),
                    String::new(),
                    Cell::new("folder", Tone::Faint),
                ),
                WorkspaceRow::Recent(path) | WorkspaceRow::Root(path) => {
                    let display = display_path(path);
                    let leaf = Path::new(path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| elide_path_left(&display, 28));
                    let parent_hint = elide_path_left(&display, 36);
                    let args = if parent_hint == leaf {
                        String::new()
                    } else {
                        parent_hint
                    };
                    let tag = if matches!(row, WorkspaceRow::Recent(_)) {
                        "recent"
                    } else {
                        "root"
                    };
                    (leaf, args, Cell::new(tag, Tone::Dim))
                }
            };
            Row::new(label, "")
                .args(args)
                .mark(!matches!(row, WorkspaceRow::ParentDir(_)) && active == Some(row.path()))
                .cells(vec![kind_cell])
        })
        .collect();
    let status = if picker.pending.is_some() {
        "Loading…".into()
    } else {
        plural(total as u64, "directory")
    };
    let title = if app.resident.current().is_some() {
        "Workspace"
    } else {
        "Workspace (new session)"
    };
    let mut footer = vec![
        FooterItem::key("↑↓", "select"),
        FooterItem::key("→", "open"),
        FooterItem::key("←", "parent"),
        FooterItem::key("enter", "apply"),
        FooterItem::key("ctrl+n", "mkdir"),
        FooterItem::key("ctrl+d", "clear"),
        FooterItem::key("esc", "close"),
    ];
    if !picker.filter.is_empty() {
        footer.insert(footer.len() - 1, FooterItem::key("ctrl+u", "clear filter"));
    }

    let mut sheet = Sheet::new(title)
        .columns(vec![ColumnSpec::right(kind_width, kind_width, 38, 3)])
        .max_rows(COMPLETION_ROWS)
        .status(status)
        .filter_bar(
            FilterBar::filter(&picker.filter, true).placeholder("type to filter or enter a path…"),
        )
        .body(body)
        .footer(footer);

    if let Some(error) = &picker.error {
        sheet = sheet.notes(vec![Line::styled(
            format!("  {}", crate::wrap::sanitize(error)),
            styles.failure(),
        )]);
    } else if looks_like_path(&picker.filter) {
        sheet = sheet.notes(vec![Line::styled(
            "  Enter to apply this path · Tab/→ to browse",
            styles.dim(),
        )]);
    } else if total == 0 && picker.pending.is_none() {
        sheet = sheet.notes(vec![Line::styled(
            "  No matching directories · type a path (e.g. ~/project) to jump",
            styles.dim(),
        )]);
    }
    sheet
        .windowed_rows(rows, window.start, total)
        .selected((total > 0).then_some(selected))
}

fn interaction_sheet(app: &App, styles: Styles) -> Option<Sheet> {
    let session = app.resident.current()?;
    let interaction = session.interaction.as_ref()?;
    let (prompt, options, approval) = match interaction.request() {
        InteractionRequestData::Approval { prompt, .. } => (
            prompt.as_str(),
            vec!["Allow once".to_owned(), "Deny".to_owned()],
            true,
        ),
        InteractionRequestData::ToolInput { request } => {
            if request.answer_kind == ToolInputAnswerKind::Text {
                return None;
            }
            (
                request.prompt.as_str(),
                request
                    .choices
                    .iter()
                    .map(|choice| choice.as_str().to_owned())
                    .collect(),
                false,
            )
        }
    };
    let call = session.transcript.tool_calls().find(|call| {
        call.key.turn_id() == Some(&interaction.turn_id)
            && call.key.tool_call_id() == interaction.tool_call_id()
    });
    let subject = Subject {
        tool: call.map_or(interaction.tool_name(), |call| call.name.as_str()),
        detail: call.map_or("", |call| call.detail.as_str()),
        input: call.and_then(|call| call.expanded_input()),
    };
    let mut sheet = approval_sheet(
        prompt,
        &subject,
        &options,
        approval,
        interaction.selected,
        styles,
    );
    if let InteractionRequestData::Approval { risk, .. } = interaction.request() {
        let level = match risk {
            minicore_host_core::ApprovalRiskData::Low => "low",
            minicore_host_core::ApprovalRiskData::Medium => "medium",
            minicore_host_core::ApprovalRiskData::High => "high",
        };
        sheet.status = Some(format!("Risk: {level}"));
    }
    if interaction.submitted {
        sheet.footer = vec![FooterItem::prompt(
            "Answer submitted · waiting for Host confirmation",
            Tone::Accent,
        )];
    }
    Some(sheet)
}

/// What an interaction is about: the tool, its one-line detail (a path, a
/// command) and the start of its input (the content or script it would run).
struct Subject<'a> {
    tool: &'a str,
    detail: &'a str,
    input: Option<&'a str>,
}

/// Input lines an approval shows before it says how many more there are.
const INPUT_PREVIEW: usize = 6;
/// The same for the diff of an `edit` or a patch.
const DIFF_PREVIEW: usize = 12;

/// The sheet for a pending interaction: the question, what would run, then
/// the approval's two rows or the choice list.
fn approval_sheet(
    prompt: &str,
    subject: &Subject<'_>,
    options: &[String],
    approval: bool,
    selected: usize,
    styles: Styles,
) -> Sheet {
    let mut body = body_lines(prompt, 72, styles.text());
    if !subject.tool.is_empty() {
        body.push(Line::from(vec![
            Span::styled(format!("{}  ", subject.tool), styles.title()),
            Span::styled(
                truncate(subject.detail.lines().next().unwrap_or(""), 100),
                styles.text(),
            ),
        ]));
    }
    if let Some(input) = subject.input.filter(|input| !input.trim().is_empty()) {
        let diff = matches!(subject.tool, "edit" | "apply_patch" | "patch");
        let lines: Vec<&str> = input
            .lines()
            .filter(|line| !diff || !is_diff_header(line))
            .collect();
        let cap = if diff { DIFF_PREVIEW } else { INPUT_PREVIEW };
        for line in lines.iter().take(cap) {
            let style = if diff {
                diff_style(line, styles)
            } else {
                styles.dim()
            };
            body.push(Line::styled(format!("  {}", truncate(line, 100)), style));
        }
        if lines.len() > cap {
            body.push(Line::styled(
                format!("  … {} more lines", lines.len() - cap),
                styles.faint(),
            ));
        }
    }
    let rows = options
        .iter()
        .enumerate()
        .map(|(index, option)| {
            if !approval {
                return Row::new(option.clone(), "");
            }
            match index {
                0 => Row::new(option.clone(), "y").tone(Tone::Success),
                1 => Row::new(option.clone(), "n").tone(Tone::Failure),
                _ => Row::new(option.clone(), ""),
            }
        })
        .collect();
    let (title, footer) = if approval {
        (
            "Approval",
            vec![
                FooterItem::key("enter", "confirm"),
                FooterItem::key("y", "allow"),
                FooterItem::key("n", "deny"),
                FooterItem::key("esc", "deny"),
            ],
        )
    } else {
        (
            "Question",
            vec![
                FooterItem::key("enter", "choose"),
                FooterItem::key("esc", "cancel turn"),
            ],
        )
    };
    Sheet::new(title)
        .kind(Kind::Column)
        .body(body)
        .rows(rows)
        .selected(Some(selected))
        .footer(footer)
}

/// The envelope lines of an `edit` diff or a patch, which say nothing the card does not.
fn is_diff_header(line: &str) -> bool {
    [
        "--- before",
        "+++ after",
        "--- a/",
        "+++ b/",
        "@@",
        "*** Begin Patch",
        "*** End Patch",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

fn diff_style(line: &str, styles: Styles) -> ratatui::style::Style {
    match line.as_bytes().first() {
        Some(b'+') => styles.success(),
        Some(b'-') => styles.failure(),
        _ => styles.dim(),
    }
}

/// The find bar: unified `/ query▌` input row inside the sheet, match position on the right.
fn find_sheet(query: &str, total: usize, current: usize) -> Sheet {
    let status = match total {
        0 => "no matches".to_owned(),
        _ => format!("{} of {total}", current + 1),
    };
    Sheet::new("Find")
        .status(status)
        .filter_bar(FilterBar::filter(query, true).placeholder("type to search transcript…"))
        .footer(vec![
            FooterItem::key("enter", "next"),
            FooterItem::key("shift+enter", "previous"),
            FooterItem::key("esc", "close"),
        ])
}

fn compact_inbox_sender(item: &crate::app::inbox::InboxItem) -> String {
    let raw = item.sender_label();
    raw.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&raw)
        .to_owned()
}

fn compact_inbox_target(app: &App, item: &crate::app::inbox::InboxItem) -> String {
    if app
        .resident
        .current()
        .is_some_and(|session| session.address() == item.target)
    {
        return "current".to_owned();
    }
    item.target_label
        .split_once(" (")
        .map_or(item.target_label.as_str(), |(head, _)| head)
        .to_owned()
}

#[allow(clippy::too_many_arguments)]
fn inbox_sheet(
    app: &App,
    tab: &crate::app::inbox::InboxTab,
    target_scope: Option<&(minicore_host_protocol::SessionRef, String)>,
    filter: &str,
    filtering: bool,
    selected: usize,
    confirm_delete: Option<&crate::app::inbox::InboxEntryKey>,
    styles: Styles,
) -> Sheet {
    use crate::app::inbox;
    use minicore_host_protocol::{InputChannel, InputQueue};

    let all = inbox::collect_items(app, target_scope);
    let shown = inbox::filter_items(&all, tab, filter);
    let tabs_data = inbox::tabs_for(&all, target_scope);

    let tabs: Vec<TabItem> = tabs_data
        .iter()
        .enumerate()
        .map(|(idx, (t, label, count))| TabItem::new(idx, format!("{label} ({count})"), t == tab))
        .collect();

    let selected_idx = (!shown.is_empty()).then_some(selected.min(shown.len().saturating_sub(1)));
    let rows: Vec<Row> = shown
        .iter()
        .map(|item| {
            let mode_cell = if item.is_result_notification() {
                Cell::with_glyph("✓ ", Tone::Success, "result", Tone::Success)
            } else {
                match (item.channel, item.queue) {
                    (InputChannel::User, InputQueue::NextStep) => {
                        Cell::with_glyph("↗ ", Tone::Accent, "steer", Tone::Accent)
                    }
                    (InputChannel::User, InputQueue::NextTurn) => {
                        Cell::with_glyph("↳ ", Tone::Dim, "next", Tone::Dim)
                    }
                    (InputChannel::Agent, InputQueue::NextStep) => {
                        Cell::with_glyph("⇥ ", Tone::Warning, "steer", Tone::Warning)
                    }
                    (InputChannel::Agent, InputQueue::NextTurn) => {
                        Cell::with_glyph("↳ ", Tone::Warning, "next", Tone::Warning)
                    }
                }
            };
            let sender = compact_inbox_sender(item);
            let target = compact_inbox_target(app, item);
            let route_cell = Cell::new(format!("{sender} → {target}"), Tone::Dim);
            let time_cell = item
                .record
                .received_at
                .map(|at| {
                    Cell::new(
                        crate::ui::blocks::clock_label(at, crate::ui::blocks::local_zone()),
                        Tone::Faint,
                    )
                })
                .unwrap_or_else(Cell::empty);

            Row::new(item.preview(), "")
                .lead_cells(vec![mode_cell, route_cell])
                .cells(vec![time_cell])
        })
        .collect();

    let selected_item = selected_idx.and_then(|idx| shown.get(idx));
    let notes = match selected_item {
        None => vec![Line::styled(
            if all.is_empty() {
                "  Inbox is empty · queued User and Agent messages appear here"
            } else if !filter.trim().is_empty() {
                "  No matching queued messages · ctrl+u clears filter"
            } else {
                "  No queued messages in this tab · press tab or click a tab to switch scope"
            },
            styles.dim(),
        )],
        Some(item) => {
            let channel = match item.channel {
                InputChannel::User => "User",
                InputChannel::Agent => "Agent",
            };
            let target_id = short_session_id(item.target.session_id.as_str());
            let meta = format!(
                "  Target {} ({target_id}) · {channel} · {}",
                item.target_label, item.wait_reason
            );
            let mut lines = vec![Line::styled(meta, styles.meta())];
            let body = if item.is_result_notification() {
                item.preview()
            } else {
                item.record.input.text.clone()
            };
            let body_lines: Vec<&str> = body.lines().collect();
            if let Some(first) = body_lines.first() {
                lines.push(Line::styled(
                    format!("  › {}", truncate(first.trim(), 108)),
                    styles.text(),
                ));
            }
            if let Some(second) = body_lines.get(1) {
                let extra = body_lines.len().saturating_sub(2);
                if extra > 0 {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("    {}", truncate(second.trim(), 92)),
                            styles.text(),
                        ),
                        Span::styled(format!(" … (+{extra} more)"), styles.faint()),
                    ]));
                } else {
                    lines.push(Line::styled(
                        format!("    {}", truncate(second.trim(), 108)),
                        styles.text(),
                    ));
                }
            }
            lines
        }
    };

    let status = if shown.len() == all.len() {
        format!("{} queued", all.len())
    } else {
        format!("{} of {}", shown.len(), all.len())
    };

    let footer = if confirm_delete.is_some() {
        vec![
            FooterItem::prompt("Remove queued message from Host?", Tone::Failure),
            FooterItem::key("y", "remove"),
            FooterItem::key("n/esc", "cancel"),
        ]
    } else if filtering {
        let mut f = vec![FooterItem::key("type", "filter")];
        if !filter.is_empty() {
            f.push(FooterItem::key("ctrl+u", "clear"));
        }
        f.push(FooterItem::key("enter/esc", "done"));
        f
    } else if let Some(item) = selected_item {
        let mut f = vec![
            FooterItem::key("tab", "scope"),
            FooterItem::key("/", "filter"),
        ];
        if !filter.is_empty() {
            f.push(FooterItem::key("ctrl+u", "clear"));
        }
        if item.channel == InputChannel::User {
            f.push(FooterItem::key("e", "edit"));
        }
        f.push(FooterItem::key("d", "remove"));
        f.push(FooterItem::key("c", "copy"));
        f.push(FooterItem::key("enter", "jump"));
        f.push(FooterItem::key("esc", "close"));
        f
    } else {
        let mut f = vec![FooterItem::key("tab", "scope")];
        if !all.is_empty() {
            f.push(FooterItem::key("/", "filter"));
        }
        if !filter.is_empty() {
            f.push(FooterItem::key("ctrl+u", "clear"));
        }
        f.push(FooterItem::key("esc", "close"));
        f
    };

    Sheet::new("Inbox")
        .status(status)
        .filter_bar(FilterBar::filter(filter, filtering).placeholder("filter"))
        .tabs(tabs)
        .lead_columns(vec![
            // Mode badge (`↗ steer`, `↳ next`, `⇥ steer`, `✓ result`)
            ColumnSpec::left(6, 9, 34, 4),
            // Compact route (`you → current`, `auditor → lead`)
            ColumnSpec::left(8, 18, 60, 2),
        ])
        .columns(vec![
            // Timestamp (`19:26:56`)
            ColumnSpec::right(8, 8, 52, 3),
        ])
        .rows(rows)
        .selected(selected_idx)
        .notes(notes)
        .notes_height(3)
        .footer(footer)
}

/// Semantic state badge for a session row (`● paused`, `● running 1m`, `○ unloaded`, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
struct StateBadge {
    glyph: &'static str,
    glyph_tone: Tone,
    label: String,
    text_tone: Tone,
}

impl StateBadge {
    fn to_cell(&self) -> Cell {
        Cell::with_glyph(
            self.glyph,
            self.glyph_tone,
            self.label.clone(),
            self.text_tone,
        )
    }
}

/// Unified Session status badge for `/sessions`, driven directly by Host's
/// authoritative `SessionStatus` and orthogonal `last_outcome` (Main & Subagent alike).
fn session_state_badge(live: Option<&Session>, info: &SessionSummary) -> StateBadge {
    let status = live.map_or(info.status, Session::status);
    let last_outcome = live.and_then(Session::last_outcome).or(info.last_outcome);
    let pause_reasons = live.map_or(info.pause_reasons.as_slice(), |s| {
        s.state.data.pause_reasons.as_slice()
    });
    let residency = live.map_or(info.residency, |s| s.state.data.residency);
    match status {
        SessionStatus::Closed => StateBadge {
            glyph: "⊘ ",
            glyph_tone: Tone::Faint,
            label: "closed".to_owned(),
            text_tone: Tone::Faint,
        },
        SessionStatus::Closing => StateBadge {
            glyph: "⊘ ",
            glyph_tone: Tone::Faint,
            label: "closing".to_owned(),
            text_tone: Tone::Faint,
        },
        SessionStatus::Blocked => StateBadge {
            glyph: "● ",
            glyph_tone: Tone::Failure,
            label: "blocked".to_owned(),
            text_tone: Tone::Failure,
        },
        SessionStatus::WaitingInput => {
            let label = match live
                .and_then(|s| s.interaction.as_ref())
                .map(crate::app::PendingInteraction::request)
            {
                Some(InteractionRequestData::Approval { .. }) => "needs approval",
                _ => "needs input",
            };
            StateBadge {
                glyph: "● ",
                glyph_tone: Tone::Warning,
                label: label.to_owned(),
                text_tone: Tone::Warning,
            }
        }
        SessionStatus::Paused => {
            let label = if pause_reasons.contains(&PauseReason::ParentPaused)
                && !pause_reasons.contains(&PauseReason::Explicit)
            {
                "paused (parent)"
            } else {
                "paused"
            };
            StateBadge {
                glyph: "● ",
                glyph_tone: Tone::Warning,
                label: label.to_owned(),
                text_tone: Tone::Warning,
            }
        }
        SessionStatus::Compacting => StateBadge {
            glyph: "● ",
            glyph_tone: Tone::Accent,
            label: "compacting".to_owned(),
            text_tone: Tone::Dim,
        },
        SessionStatus::Running => {
            let label = live
                .and_then(|s| s.live.as_ref())
                .map(|turn| format!("running {}", super::status::minutes(turn.started.elapsed())))
                .unwrap_or_else(|| "running".to_owned());
            StateBadge {
                glyph: "● ",
                glyph_tone: Tone::Success,
                label,
                text_tone: Tone::Dim,
            }
        }
        SessionStatus::Idle => {
            if last_outcome == Some(TurnOutcome::Failed) || live.is_some_and(failed_unseen) {
                StateBadge {
                    glyph: "✗ ",
                    glyph_tone: Tone::Failure,
                    label: "idle · failed".to_owned(),
                    text_tone: Tone::Failure,
                }
            } else if live.is_some_and(|s| s.unseen) {
                StateBadge {
                    glyph: "● ",
                    glyph_tone: Tone::Accent,
                    label: "new".to_owned(),
                    text_tone: Tone::Accent,
                }
            } else {
                let label = match residency {
                    Residency::Unloaded => "unloaded",
                    Residency::Loading => "loading",
                    Residency::Unloading => "unloading",
                    Residency::Loaded => "idle",
                };
                StateBadge {
                    glyph: "○ ",
                    glyph_tone: Tone::Faint,
                    label: label.to_owned(),
                    text_tone: Tone::Faint,
                }
            }
        }
    }
}

/// A background turn ended in failure and the session was not opened since.
fn failed_unseen(session: &Session) -> bool {
    session.unseen
        && matches!(
            session.transcript.blocks().last(),
            Some(Block::TurnEnd {
                outcome: TurnOutcome::Failed,
                ..
            })
        )
}

/// Window within which a session counts as recently active in `/sessions` (8 hours).
const RECENT_SESSION_SECS: i64 = 8 * 3600;

fn is_recent_session(updated_at: Timestamp, now_seconds: i64) -> bool {
    now_seconds.saturating_sub(super::blocks::timestamp(updated_at).as_second())
        <= RECENT_SESSION_SECS
}

/// What sets one sessions-picker row apart from the others.
struct RowContext {
    agent: Option<String>,
    state: Option<StateBadge>,
    current: bool,
    running: bool,
    other_workspace: bool,
}

/// Builds one structured Sessions row with recent-8h accent highlighting and
/// aligned State / Agent / Workspace / Age columns.
fn session_row(info: &SessionSummary, context: &RowContext, now_seconds: i64) -> Row {
    let has_title = overlay::session_title(info).is_some();
    let has_preview = info
        .first_user_preview
        .as_deref()
        .is_some_and(|text| !text.is_empty());
    let has_label = has_title || has_preview;
    let recent = context.running || is_recent_session(info.last_activity_at, now_seconds);
    let tone = if recent {
        if has_label { Tone::Accent } else { Tone::Plain }
    } else if has_title {
        Tone::Plain
    } else if has_preview {
        Tone::Dim
    } else {
        Tone::Faint
    };
    let state_cell = context
        .state
        .as_ref()
        .map(StateBadge::to_cell)
        .unwrap_or_else(Cell::empty);
    let agent_cell = context
        .agent
        .as_ref()
        .map(|name| Cell::new(name.clone(), Tone::Dim))
        .unwrap_or_else(Cell::empty);
    let ws_cell = if context.other_workspace
        && let Some(name) = workspace_name(info)
    {
        Cell::with_glyph("◆ ", Tone::Accent, name.into_owned(), Tone::Dim)
    } else {
        Cell::empty()
    };
    let id_cell = if !has_label {
        Cell::empty()
    } else {
        Cell::new(short_session_id(info.id.as_str()), Tone::Faint)
    };
    let age_tone = if recent { Tone::Accent } else { Tone::Faint };
    let age_cell = Cell::new(age_label(info.last_activity_at, now_seconds), age_tone);

    Row::new(session_label(info), "")
        .tone(tone)
        .mark(context.current)
        .cells(vec![state_cell, agent_cell, ws_cell, id_cell, age_cell])
}

/// Builds `├─ ` / `└─ ` / `│  ` tree prefixes for visible forked child sessions
/// whose `tree_parent` is also present in `shown`. Deep nesting beyond 4 levels
/// collapses leading ancestor stems into `… ` so session titles stay legible.
fn session_tree_prefixes(shown: &[&SessionSummary]) -> Vec<String> {
    const MAX_STEMS: usize = 4;
    let n = shown.len();
    let index_by_ref: std::collections::HashMap<_, usize> = shown
        .iter()
        .enumerate()
        .map(|(i, s)| ((&s.agent_id, &s.id), i))
        .collect();

    // Only connect a child to a parent that precedes it in `shown` (guarantees
    // DFS consistency and zero dangling lines under fuzzy search filters).
    let mut parent_of: Vec<Option<usize>> = vec![None; n];
    let mut last_child_of: Vec<Option<usize>> = vec![None; n];
    for (i, s) in shown.iter().enumerate() {
        if let Some(parent_ref) = &s.tree_parent
            && let Some(&p) = index_by_ref.get(&(&parent_ref.agent_id, &parent_ref.session_id))
            && p < i
        {
            parent_of[i] = Some(p);
            last_child_of[p] = Some(i);
        }
    }

    let mut prefixes = Vec::with_capacity(n);
    for i in 0..n {
        let Some(parent) = parent_of[i] else {
            prefixes.push(String::new());
            continue;
        };
        // Collect enclosing ancestor continuation bars from parent upward.
        let mut stems = Vec::new();
        let mut anc = parent;
        while stems.len() < MAX_STEMS {
            let Some(gp) = parent_of[anc] else { break };
            let has_more_siblings = last_child_of[gp].is_some_and(|last| last > anc);
            stems.push(has_more_siblings);
            anc = gp;
        }
        stems.reverse();

        let mut out = String::new();
        if parent_of[anc].is_some() {
            out.push_str("… ");
        }
        for &bar in &stems {
            out.push_str(if bar { "│  " } else { "   " });
        }
        let is_last = last_child_of[parent] == Some(i);
        out.push_str(if is_last { "└─ " } else { "├─ " });
        prefixes.push(out);
    }
    prefixes
}

/// The selected session's fixed 2-line preview:
/// - Row 1: workspace · model/reasoning · id (plus inline accented `Copied from` for forks)
/// - Row 2: `› first user prompt` or quiet `No messages yet` placeholder
///
/// Keeping the preview strictly 2 lines prevents vertical sheet jitter while scrolling.
fn session_preview(app: &App, info: &SessionSummary, styles: Styles) -> Vec<Line<'static>> {
    let mut facts = Vec::new();
    if let Some(workspace) = &info.workspace {
        let rel = super::transcript::home_relative(Path::new(&workspace.path))
            .display()
            .to_string();
        facts.push(elide_path_left(&rel, 36));
    }
    facts.push(format!(
        "{}/{}",
        info.model,
        reasoning_label(info.reasoning)
    ));
    facts.push(format!("id {}", short_session_id(info.id.as_str())));

    let mut meta_spans = vec![Span::styled(
        format!("  {}", facts.join(" · ")),
        styles.meta(),
    )];
    if let Some(source) = &info.forked_from {
        let source_name = app
            .session_summary(&source.session)
            .map(session_label)
            .unwrap_or_else(|| short_session_id(source.session.session_id.as_str()));
        let anchor = source
            .turn_id
            .as_ref()
            .map_or("root", |id| short_session_id(id.as_str()));
        meta_spans.push(Span::styled(" · ", styles.faint()));
        meta_spans.push(Span::styled(
            format!("Copied from {} @ {anchor}", truncate(source_name, 26)),
            styles.accent(),
        ));
    }

    let second = match info
        .first_user_preview
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        Some(first) => Line::styled(format!("  › {}", truncate(first, 108)), styles.dim()),
        None => Line::styled("  No messages yet", styles.faint()),
    };

    vec![Line::from(meta_spans), second]
}

/// `now`, `5m`, `3h`, `2d`, `1w`, `4mo` or `2y` from the Host timestamp.
fn age_label(updated_at: Timestamp, now: i64) -> String {
    let seconds = now.saturating_sub(super::blocks::timestamp(updated_at).as_second());
    match seconds {
        ..=59 => "now".into(),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        86_400..=604_799 => format!("{}d", seconds / 86_400),
        604_800..=2_591_999 => format!("{}w", seconds / 604_800),
        2_592_000..=31_535_999 => format!("{}mo", seconds / 2_592_000),
        _ => format!("{}y", seconds / 31_536_000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Palette;
    use serde_json::json;

    fn styles() -> Styles {
        Styles::of(Palette::dark())
    }

    fn text(line: &Line) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn the_slash_palette_builds_a_compact_sheet_with_hotkeys_and_empty_note() {
        let mut app = crate::ui::snapshots::app();
        app.composer.set_text("/tas");
        app.overlay = Overlay::Palette { selected: 0 };
        let sheet = completion_sheet(&app, styles()).expect("palette sheet");
        assert_eq!(sheet.title, "Commands");
        assert_eq!(sheet.max_rows, COMPLETION_ROWS);
        assert!(
            sheet
                .rows
                .iter()
                .any(|row| row.label == "/tasks" && row.badge == "ctrl+b")
        );

        app.composer.set_text("/zzzz-no-such-cmd");
        let empty = completion_sheet(&app, styles()).expect("empty palette sheet");
        assert!(empty.rows.is_empty());
        assert!(
            empty
                .notes
                .iter()
                .map(text)
                .any(|row| row.contains("No matching command"))
        );
    }

    fn info() -> SessionSummary {
        let fixture = crate::ui::snapshots::app();
        let mut info = crate::ui::snapshots::catalog(fixture.resident.current().unwrap());
        info.id = "1acdef0123456789abcd".parse().unwrap();
        info.title = Some("Fix the parser".into());
        info.workspace = None;
        info.last_activity_at = stamp("2026-01-02T03:04:05.006Z");
        info
    }
    fn stamp(value: &str) -> Timestamp {
        serde_json::from_value(json!(value)).unwrap()
    }
    fn now() -> i64 {
        super::super::blocks::timestamp(stamp("2026-01-02T06:04:05.006Z")).as_second()
    }

    const NO_SUBJECT: Subject<'static> = Subject {
        tool: "",
        detail: "",
        input: None,
    };

    fn body_text(sheet: &Sheet) -> Vec<String> {
        sheet.body.iter().map(text).collect()
    }

    #[test]
    fn the_approval_sheet_offers_allow_then_deny_with_their_keys() {
        let options = vec!["Allow once".to_owned(), "Deny".to_owned()];
        let sheet = approval_sheet(
            "Write src/main.rs?",
            &NO_SUBJECT,
            &options,
            true,
            0,
            styles(),
        );
        assert_eq!(sheet.title, "Approval");
        assert!(
            sheet.footer.contains(&FooterItem::key("y", "allow"))
                && sheet.footer.contains(&FooterItem::key("n", "deny"))
        );
        assert_eq!(sheet.rows[0].label, "Allow once");
        assert_eq!(sheet.rows[0].detail, "y");
        assert_eq!(sheet.rows[0].tone, Tone::Success);
        assert_eq!(sheet.rows[1].detail, "n");
        assert_eq!(sheet.rows[1].tone, Tone::Failure);
        assert_eq!(sheet.selected, Some(0));
    }

    #[test]
    fn a_choice_prompt_has_no_allow_deny_keys() {
        let options = vec!["red".to_owned(), "blue".to_owned()];
        let sheet = approval_sheet("Pick one", &NO_SUBJECT, &options, false, 0, styles());
        assert_eq!(sheet.title, "Question");
        assert!(sheet.rows.iter().all(|row| row.detail.is_empty()));
        assert!(!sheet.footer.contains(&FooterItem::key("y", "allow")));
    }

    #[test]
    fn the_approval_sheet_wraps_the_prompt_and_shows_the_tool_detail() {
        let options = vec!["Allow once".to_owned()];
        let sheet = approval_sheet(
            "The agent wants to write a file that already exists and will be replaced entirely",
            &Subject {
                tool: "write",
                detail: "src/main.rs",
                input: None,
            },
            &options,
            true,
            0,
            styles(),
        );
        let body = body_text(&sheet);
        assert!(body.len() >= 3, "the prompt wraps: {body:?}");
        assert_eq!(body.last().unwrap(), "write  src/main.rs");
    }

    /// An approval says what would run: the command or the content, bounded.
    #[test]
    fn the_approval_sheet_previews_the_input_it_would_run() {
        let options = vec!["Allow once".to_owned(), "Deny".to_owned()];
        let input = (1..=9)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let sheet = approval_sheet(
            "Allow tool `write` for this call?",
            &Subject {
                tool: "write",
                detail: "notes.txt",
                input: Some(&input),
            },
            &options,
            true,
            0,
            styles(),
        );
        let body = body_text(&sheet);
        assert_eq!(body[1], "write  notes.txt");
        assert_eq!(body[2], "  line 1");
        assert_eq!(body[7], "  line 6");
        assert_eq!(body[8], "  … 3 more lines");
        assert_eq!(body.len(), 9);
    }

    #[test]
    fn the_find_bar_shows_the_query_and_the_match_position() {
        let sheet = find_sheet("", 0, 0);
        assert_eq!(sheet.title, "Find");
        assert_eq!(sheet.status.as_deref(), Some("no matches"));
        assert_eq!(
            sheet.filter_bar.as_ref().map(|f| f.query.as_str()),
            Some("")
        );
        let sheet = find_sheet("parser", 5, 2);
        assert_eq!(sheet.title, "Find");
        assert_eq!(
            sheet.filter_bar.as_ref().map(|f| f.query.as_str()),
            Some("parser")
        );
        assert_eq!(sheet.status.as_deref(), Some("3 of 5"));
    }

    fn context(current: bool, other_workspace: bool) -> RowContext {
        RowContext {
            agent: None,
            state: None,
            current,
            running: false,
            other_workspace,
        }
    }

    #[test]
    fn a_session_row_highlights_recent_activity_and_uses_structured_columns() {
        let mut ctx = context(true, true);
        ctx.agent = Some("Coder".into());
        ctx.running = true;
        ctx.state = Some(StateBadge {
            glyph: "● ",
            glyph_tone: Tone::Success,
            label: "running 0m".into(),
            text_tone: Tone::Dim,
        });
        let mut other = info();
        other.workspace = Some(serde_json::from_value(json!({"path":"/work/stockroom"})).unwrap());
        let row = session_row(&other, &ctx, now());
        assert_eq!(row.label, "Fix the parser");
        assert_eq!(row.tone, Tone::Accent);
        assert_eq!(row.mark, Some(true));
        assert_eq!(row.cells.len(), 5);
        assert_eq!(row.cells[0].text, "running 0m");
        assert_eq!(row.cells[1].text, "Coder");
        assert_eq!(row.cells[2].text, "stockroom");
        assert_eq!(row.cells[3].text, "1acdef");
        assert_eq!(row.cells[4].text, "3h");
        assert_eq!(row.cells[4].tone, Tone::Accent);

        // Older than 8h (and not running) drops back to neutral / faint age.
        let stale_now = now() + 9 * 3600;
        let stale_ctx = context(false, false);
        let stale_row = session_row(&other, &stale_ctx, stale_now);
        assert_eq!(stale_row.tone, Tone::Plain);
        assert_eq!(stale_row.cells[4].tone, Tone::Faint);
    }

    #[test]
    fn session_labels_use_titles_then_user_previews_then_ids() {
        let mut info = info();
        info.first_user_preview = Some("Investigate network latency".into());
        // Beyond the 8-hour recent window, title/preview/id fall back cleanly.
        let older_now = now() + 12 * 3600;
        let row = session_row(&info, &context(false, false), older_now);
        assert_eq!(row.label, "Fix the parser");
        assert_eq!(row.tone, Tone::Plain);
        let matches = |info: &SessionSummary, text: &str| {
            !overlay::matching_sessions(std::slice::from_ref(info), text).is_empty()
        };
        assert!(matches(&info, "fix parser"));
        assert!(matches(&info, "network latency"));
        assert!(matches(&info, "1acdef"));
        assert!(matches(&info, info.id.as_str()));
        info.title = Some("  ".into());
        let row = session_row(&info, &context(true, false), older_now);
        assert_eq!(row.label, "Investigate network latency");
        assert_eq!(row.tone, Tone::Dim);
        info.first_user_preview = None;
        let row = session_row(&info, &context(true, false), older_now);
        assert_eq!(row.label, "1acdef");
        assert_eq!(row.tone, Tone::Faint);
        assert!(row.cells[3].text.is_empty());

        // Within 8h, even a preview-only session highlights with Tone::Accent.
        info.first_user_preview = Some("Investigate network latency".into());
        let recent_row = session_row(&info, &context(false, false), now());
        assert_eq!(recent_row.tone, Tone::Accent);
        assert_eq!(recent_row.cells[4].tone, Tone::Accent);
    }

    #[test]
    fn ages_cover_every_unit() {
        let stamp = stamp("2026-01-02T03:04:05Z");
        let base = super::super::blocks::timestamp(stamp).as_second();
        let age = |seconds| age_label(stamp, base + seconds);
        assert_eq!(age(30), "now");
        assert_eq!(age(600), "10m");
        assert_eq!(age(7200), "2h");
        assert_eq!(age(172_800), "2d");
        assert_eq!(age(14 * 86_400), "2w");
        assert_eq!(age(100 * 86_400), "3mo");
        assert_eq!(age(800 * 86_400), "2y");
    }

    #[test]
    fn a_model_shows_its_provider_and_declared_window() {
        let model: ModelDescription = serde_json::from_value(json!({
            "model":"cus-oai/gpt-6-luna","provider":"cus-oai","context_window":400_000,"supported_reasoning":["low"],"supports_tools":true,"supports_web_search":true
        })).unwrap();
        assert_eq!(provider(&model), Some("cus-oai"));
        assert_eq!(model_details(&model), "cus-oai/gpt-6-luna · 400k context");
        let bare: ModelDescription = serde_json::from_value(json!({"model":"x","provider":"","context_window":32000,"supported_reasoning":[],"supports_tools":true,"supports_web_search":true})).unwrap();
        assert_eq!(provider(&bare), None);
        assert_eq!(model_details(&bare), "x · 32k context");
    }

    #[test]
    fn plural_handles_consonant_y_nouns() {
        assert_eq!(plural(1, "directory"), "1 directory");
        assert_eq!(plural(6, "directory"), "6 directories");
        assert_eq!(plural(0, "entry"), "0 entries");
        assert_eq!(plural(2, "key"), "2 keys");
    }

    #[test]
    fn forked_sessions_group_under_parents_with_tree_prefixes() {
        let mut root = info();
        root.id = format!("{:020}", 1).parse().unwrap();
        root.title = Some("Root".into());
        root.last_activity_at = stamp("2026-01-01T00:00:00Z");

        let mut other = info();
        other.id = format!("{:020}", 2).parse().unwrap();
        other.title = Some("Other".into());
        other.last_activity_at = stamp("2026-01-01T01:00:00Z");

        let mut child_a = info();
        child_a.id = format!("{:020}", 3).parse().unwrap();
        child_a.title = Some("Child A".into());
        child_a.tree_parent = Some(overlay::session_target(&root));
        child_a.last_activity_at = stamp("2026-01-01T02:00:00Z");

        let mut grandchild = info();
        grandchild.id = format!("{:020}", 4).parse().unwrap();
        grandchild.title = Some("Grandchild".into());
        grandchild.tree_parent = Some(overlay::session_target(&child_a));
        grandchild.last_activity_at = stamp("2026-01-01T04:00:00Z");

        let mut child_b = info();
        child_b.id = format!("{:020}", 5).parse().unwrap();
        child_b.title = Some("Child B".into());
        child_b.tree_parent = Some(overlay::session_target(&root));
        child_b.last_activity_at = stamp("2026-01-01T03:00:00Z");

        let mut orphan = info();
        orphan.id = format!("{:020}", 6).parse().unwrap();
        orphan.title = Some("Orphan".into());
        orphan.tree_parent = Some(minicore_host_protocol::SessionRef {
            agent_id: root.agent_id.clone(),
            session_id: format!("{:020}", 999).parse().unwrap(),
        });
        orphan.last_activity_at = stamp("2026-01-01T00:30:00Z");

        let ordered =
            overlay::order_session_tree(&[&root, &other, &child_a, &grandchild, &child_b, &orphan]);
        let titles: Vec<&str> = ordered.iter().map(|s| overlay::session_label(s)).collect();
        assert_eq!(
            titles,
            [
                "Root",
                "Child A",
                "Grandchild",
                "Child B",
                "Other",
                "Orphan"
            ]
        );
        let prefixes = session_tree_prefixes(&ordered);
        assert_eq!(prefixes, ["", "├─ ", "│  └─ ", "└─ ", "", ""]);

        // Subtree-ranked ordering keeps children directly under the live parent!
        let live_ordered = overlay::order_session_tree_by(
            &[&root, &other, &child_a, &grandchild, &child_b, &orphan],
            |s| {
                let live = if s.id == root.id { 0 } else { usize::MAX };
                (live, true, s.last_activity_at)
            },
        );
        let live_titles: Vec<&str> = live_ordered
            .iter()
            .map(|s| overlay::session_label(s))
            .collect();
        assert_eq!(live_titles[0], "Root");
        assert_eq!(live_titles[1], "Child A");
        assert_eq!(live_titles[2], "Grandchild");
        assert_eq!(live_titles[3], "Child B");

        // Filtering out Root leaves Child A without a dangling connector.
        let filtered = vec![&child_a, &grandchild];
        assert_eq!(session_tree_prefixes(&filtered), ["", "└─ "]);
    }

    #[test]
    fn session_tree_prefix_depth_is_bounded_without_losing_nearest_stems() {
        let chain: Vec<_> = (0..1000)
            .map(|index| {
                let mut node = info();
                node.id = format!("{index:020}").parse().unwrap();
                if index > 0 {
                    node.tree_parent = Some(minicore_host_protocol::SessionRef {
                        agent_id: node.agent_id.clone(),
                        session_id: format!("{:020}", index - 1).parse().unwrap(),
                    });
                }
                node
            })
            .collect();
        let prefixes = session_tree_prefixes(&chain.iter().collect::<Vec<_>>());
        assert_eq!(prefixes[0], "");
        assert_eq!(prefixes[1], "└─ ");
        assert_eq!(prefixes[5], "            └─ ");
        assert!(
            prefixes[6..]
                .iter()
                .all(|prefix| prefix == "…             └─ ")
        );
    }

    #[test]
    fn inbox_empty_hides_row_actions_and_confirm_uses_prompt_item() {
        let app = crate::ui::snapshots::app();
        let empty = inbox_sheet(
            &app,
            &crate::app::inbox::InboxTab::All,
            None,
            "",
            false,
            0,
            None,
            styles(),
        );
        assert!(empty.rows.is_empty());
        assert_eq!(empty.tabs.len(), 3);
        assert!(empty.filter_bar.is_some());
        assert!(!empty.footer.contains(&FooterItem::key("e", "edit")));
        assert!(!empty.footer.contains(&FooterItem::key("d", "remove")));
        assert!(!empty.footer.contains(&FooterItem::key("enter", "jump")));
        assert!(empty.footer.contains(&FooterItem::key("esc", "close")));

        let key = crate::app::inbox::InboxEntryKey {
            target: app.resident.current().unwrap().address(),
            message_id: format!("{:020}", 9).parse().unwrap(),
        };
        let confirming = inbox_sheet(
            &app,
            &crate::app::inbox::InboxTab::All,
            None,
            "",
            false,
            0,
            Some(&key),
            styles(),
        );
        assert!(matches!(
            confirming.footer.first(),
            Some(FooterItem::Prompt { text, tone: Tone::Failure }) if text.contains("Remove")
        ));
    }

    #[test]
    fn models_and_agents_sheets_populate_structured_columns() {
        let mut app = crate::ui::snapshots::app();
        app.agents[0].role = "Lead Engineer".into();
        let agents = agents_sheet(&app, "", 0, styles());
        assert_eq!(agents.title, "Agents");
        assert_eq!(agents.rows[0].cells[0].text, "Lead Engineer");
        assert_eq!(agents.rows[0].cells[1].text, "active");
        assert_eq!(agents.rows[0].cells[1].glyph, Some(("● ", Tone::Success)));

        let model: ModelDescription = serde_json::from_value(json!({
            "model":"luna/gpt-6-luna","provider":"luna","context_window":372_000,"supported_reasoning":["auto","high"],"supports_tools":true,"supports_web_search":true,"web_search":"live"
        })).unwrap();
        app.models.push(model);
        let models = models_sheet(&app, "", 0, styles());
        assert_eq!(models.title, "Models");
        assert_eq!(models.rows[0].cells[0].text, "luna");
        assert_eq!(models.rows[0].cells[1].text, "372k ctx");
        assert_eq!(models.rows[0].cells[2].text, "reasoning · web");
    }

    #[test]
    fn sessions_sheet_exposes_workspace_tabs_only_when_multiple_workspaces_exist() {
        let mut app = crate::ui::snapshots::app();
        let single_rows = app.session_rows();
        let single = sessions_sheet(
            &app,
            &single_rows,
            &SessionsState {
                filter: "",
                selected: 0,
                scope: SessionScope::All,
                renaming: None,
            },
            styles(),
        );
        assert_eq!(single.tabs.len(), 2);
        assert!(single.tabs[0].active && single.tabs[0].label.starts_with("All"));
        assert!(single.tabs[1].label.starts_with("Running"));

        let mut other = info();
        other.id = format!("{:020}", 99).parse().unwrap();
        other.workspace = Some(serde_json::from_value(json!({"path":"/work/other-repo"})).unwrap());
        app.agents[0].sessions.push(other);
        let multi_rows = app.session_rows();
        let multi = sessions_sheet(
            &app,
            &multi_rows,
            &SessionsState {
                filter: "",
                selected: 0,
                scope: SessionScope::All,
                renaming: None,
            },
            styles(),
        );
        assert_eq!(multi.tabs.len(), 3);
        assert!(multi.tabs[0].active && multi.tabs[0].label.starts_with("All"));
        assert!(multi.tabs[1].label.starts_with("Running"));
    }

    #[test]
    fn sessions_sheet_height_stays_constant_across_empty_normal_and_forked_rows() {
        let mut app = crate::ui::snapshots::app();
        let parent_ref = overlay::session_target(&app.agents[0].sessions[0]);

        let mut empty = info();
        empty.id = format!("{:020}", 10).parse().unwrap();
        empty.title = None;
        empty.first_user_preview = None;

        let mut normal = info();
        normal.id = format!("{:020}", 11).parse().unwrap();
        normal.title = Some("Normal".into());
        normal.first_user_preview = Some("Fix the parser".into());

        let mut forked = info();
        forked.id = format!("{:020}", 12).parse().unwrap();
        forked.title = Some("Forked".into());
        forked.first_user_preview = Some("Explore alternative".into());
        forked.tree_parent = Some(parent_ref.clone());
        forked.forked_from = Some(minicore_host_protocol::SessionForkOrigin {
            session: parent_ref,
            turn_id: None,
        });

        app.agents[0].sessions.extend([empty, normal, forked]);
        let rows = app.session_rows();
        let heights: Vec<u16> = (0..rows.len())
            .map(|selected| {
                sessions_sheet(
                    &app,
                    &rows,
                    &SessionsState {
                        filter: "",
                        selected,
                        scope: SessionScope::All,
                        renaming: None,
                    },
                    styles(),
                )
                .height()
            })
            .collect();
        assert!(
            heights.windows(2).all(|w| w[0] == w[1]),
            "sheet height bounced across rows: {heights:?}"
        );
    }
}
