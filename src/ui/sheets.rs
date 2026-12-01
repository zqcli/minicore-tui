//! Builders for the selectors and the inline completion list: the sessions,
//! model and reasoning pickers, the approval prompt and the find bar each turn
//! app state into one [`Sheet`]; the command and `@` file lists are plain rows.

use ratatui::text::{Line, Span};

use crate::app::commands::COMMANDS;
use crate::app::overlay::{self, matching_models, session_label, short_session_id, workspace_name};
use crate::app::{App, LiveStatus, Overlay, Session};
use crate::transcript::Block;
use minicore_host_core::{InteractionRequestData, ModelDescription, SessionSummary};
use minicore_host_protocol::{
    AgentLifecycle, ReasoningPreference, Residency, Scheduling, SessionLifecycle, StorageMode,
    Timestamp, TurnOutcome,
};
use minicore_host_runtime::tools::ToolInputAnswerKind;

use super::blocks::plural;
use super::panel::{Kind, Row, Sheet, Tone, body_lines, truncate};
use super::theme::Styles;

/// Rows of the completion list that show at once.
const COMPLETION_ROWS: usize = 8;

/// The sheet for the current overlay; a pending interaction is one too, as it owns the keyboard.
pub fn sheet(app: &App, styles: Styles) -> Option<Sheet> {
    Some(match &app.overlay {
        Overlay::Confirm { title, lines, .. } => Sheet::new(title, "y confirm · n/esc cancel")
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
                    Sheet::new("Local input confirmations", "esc close").notes(vec![Line::styled(
                        "  No unconfirmed input: every send was accepted",
                        styles.dim(),
                    )]),
                );
            }
            let mut sheet = Sheet::new(
                "Local input confirmations",
                "e edit · r resend · c copy · d forget · esc close",
            )
            .kind(Kind::Session)
            .rows(
                app.local_inputs
                    .iter()
                    .map(|input| {
                        Row::new(
                            format!("tui-{} · {}", input.id, input.status.label()),
                            format!(
                                "{} · {}",
                                input.target.session.agent_id, input.target.session.session_id
                            ),
                        )
                    })
                    .collect(),
            )
            .selected(app.selected_local_input().and_then(|input| {
                app.local_inputs
                    .iter()
                    .position(|known| known.id == input.id)
            }));
            if let Some(input) = app.selected_local_input() {
                sheet = sheet.notes(vec![Line::styled(
                    format!("  › {}", truncate(input.entry.text(), 110)),
                    styles.dim(),
                )]);
            }
            match mode {
                ReviewMode::Resend(_)|ReviewMode::ResendEdited(_)=>sheet.hint="May already be accepted; sending again can duplicate input · y resend · enter/esc cancel".into(),
                ReviewMode::Forget(_)=>sheet.hint="Forgetting does not cancel a possibly accepted input · y forget · enter/esc cancel".into(),
                _=>{},
            }
            if matches!(mode, ReviewMode::Resend(_) | ReviewMode::ResendEdited(_))
                && app
                    .selected_local_input()
                    .is_some_and(|input| input.status == crate::app::unconfirmed::Status::Rejected)
            {
                sheet.hint =
                    "Rejected before acceptance · y send as a new operation · enter/esc cancel"
                        .into();
            }
            sheet.status("Unconfirmed is not unsent; no automatic resend")
        }
        Overlay::None => return interaction_sheet(app, styles),
        Overlay::Sessions {
            filter,
            selected,
            rows,
            renaming,
        } => {
            let state = SessionsState {
                filter,
                selected: *selected,
                renaming: renaming.as_ref(),
            };
            sessions_sheet(app, rows, &state, styles)
        }
        Overlay::Models { filter, selected } => models_sheet(app, filter, *selected, styles),
        Overlay::Agents { filter, selected } => agents_sheet(app, filter, *selected, styles),
        Overlay::AgentDelete {
            name,
            agent_id,
            sessions,
            selected,
            ..
        } => Sheet::new(
            format!("Delete Agent: {name}"),
            "↑↓ review sessions · y delete captured scope · esc cancel",
        )
        .kind(Kind::Session)
        .status(format!(
            "Permanently delete Agent and {}",
            plural(sessions.len() as u64, "session")
        ))
        .body(vec![
            Line::styled(format!("  Agent {agent_id}"), styles.failure()),
            Line::styled(
                "  This deletes the listed sessions and their stored history.",
                styles.failure(),
            ),
        ])
        .rows(
            sessions
                .iter()
                .map(|(id, title)| Row::new(title.clone(), id.to_string()).tone(Tone::Failure))
                .collect(),
        )
        .selected(Some(*selected))
        .notes(if sessions.is_empty() {
            vec![Line::styled(
                "  No child sessions in the captured scope.",
                styles.dim(),
            )]
        } else {
            Vec::new()
        }),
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
        | Overlay::Usage(_) => return None,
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
                let sheet =
                    Sheet::new("Prompt templates", "↑↓ select · tab/enter fill · esc close")
                        .kind(Kind::Column)
                        .max_rows(COMPLETION_ROWS)
                        .status(plural(rows.len() as u64, "template"));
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
                        let clean_detail = detail
                            .strip_prefix("✓ current · ")
                            .or_else(|| detail.strip_prefix("✓ current"))
                            .unwrap_or(&detail)
                            .to_owned();
                        Row::new(value, clean_detail).mark(is_current)
                    })
                    .collect();
                let mut sheet = Sheet::new(
                    format!("/{cmd}"),
                    "↑↓ select · tab fill · enter run · pgup/pgdn · esc close",
                )
                .kind(Kind::Column)
                .max_rows(COMPLETION_ROWS)
                .status(plural(rows.len() as u64, "choice"));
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
            let mut sheet = Sheet::new(
                "Commands",
                "↑↓ select · tab complete · enter run · pgup/pgdn · esc close",
            )
            .kind(Kind::Column)
            .max_rows(COMPLETION_ROWS)
            .status(status);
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
            let rows: Vec<Row> = browser
                .rows()
                .into_iter()
                .map(|entry| {
                    Row::new(
                        if entry.is_file {
                            entry.name.clone()
                        } else {
                            format!("{}/", entry.name)
                        },
                        if entry.is_file { "file" } else { "folder" },
                    )
                })
                .collect();
            let status = if browser.pending.is_some() {
                "Loading…".into()
            } else {
                plural(rows.len() as u64, "item")
            };
            let mut sheet = Sheet::new(
                "Files",
                "↑↓ select · enter/tab open or insert · ctrl+u clear · esc close",
            )
            .kind(Kind::Column)
            .max_rows(COMPLETION_ROWS)
            .status(status)
            .search(&browser.filter)
            .body(vec![Line::styled(
                format!("  {}", crate::wrap::sanitize(&browser.directory)),
                styles.dim(),
            )]);
            let note = if let Some(error) = &browser.error {
                Some(error.as_str())
            } else if std::path::Path::new(&browser.filter).is_absolute() {
                Some("Enter to open this path")
            } else if rows.is_empty() && browser.pending.is_none() {
                Some("No matching entries · type an absolute path to jump")
            } else {
                None
            };
            if let Some(note) = note {
                sheet = sheet.notes(vec![Line::styled(
                    format!("  {}", crate::wrap::sanitize(note)),
                    styles.dim(),
                )]);
            }
            Some(sheet.rows(rows).selected(Some(*selected)))
        }
        _ => None,
    }
}

/// The sessions picker's own state, as the sheet shows it.
struct SessionsState<'a> {
    filter: &'a str,
    selected: usize,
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
        renaming,
    } = *state;
    let foreground = app.resident.current().map(Session::address);
    let now = jiff::Timestamp::now().as_second();
    if let Some((target, title)) = renaming {
        let name = app
            .session_summary(target)
            .map(session_label)
            .unwrap_or_else(|| short_session_id(target.session_id.as_str()));
        return Sheet::new("Rename Session", "enter save · esc cancel")
            .status(name)
            .input(title, "enter new title…");
    }
    let shown = app.picker_sessions(rows, filter);
    let workspace = app.workspace.to_string_lossy();
    let status = if shown.len() == rows.len() {
        plural(rows.len() as u64, "session")
    } else {
        format!("{} of {}", shown.len(), rows.len())
    };
    let prefixes = session_tree_prefixes(&shown);
    let list = shown
        .iter()
        .zip(prefixes)
        .map(|(info, prefix)| {
            let target = overlay::session_target(info);
            let current = foreground.as_ref() == Some(&target);
            let live = app.resident.find(&target);
            let context = RowContext {
                state: live.and_then(live_state).or_else(|| catalog_state(info)),
                current,
                other_workspace: info
                    .workspace
                    .as_ref()
                    .is_some_and(|value| value.path != workspace),
                agent: Some(agent_label(app, &info.agent_id)),
            };
            session_row(info, &context, now).prefix(prefix)
        })
        .collect::<Vec<_>>();
    let hint = if filter.is_empty() {
        "enter open · ctrl+n rename · ctrl+d delete · esc close"
    } else {
        "enter open · ctrl+n rename · ctrl+d delete · ctrl+u clear · esc close"
    };
    let notes = match shown.get(selected) {
        None => vec![Line::styled("  No sessions found", styles.dim())],
        Some(info) => session_preview(app, info, styles),
    };
    Sheet::new("Resume Session", hint)
        .status(status)
        .search(filter)
        .kind(Kind::Session)
        .rows(list)
        .selected(Some(selected))
        .notes(notes)
}

fn models_sheet(app: &App, filter: &str, selected: usize, styles: Styles) -> Sheet {
    let current = app.model_id();
    let shown = matching_models(&app.models, filter);
    let status = if shown.len() == app.models.len() {
        plural(app.models.len() as u64, "model")
    } else {
        format!("{} of {}", shown.len(), app.models.len())
    };
    let rows = shown
        .iter()
        .map(|model| {
            let provider = provider(model).map(|name| format!("[{name}]"));
            Row::new(model.model.to_string(), provider.unwrap_or_default())
                .mark(Some(model.model.as_str()) == current)
        })
        .collect::<Vec<_>>();
    let notes = match shown.get(selected) {
        Some(model) => vec![Line::styled(
            format!(
                "  {} context window",
                super::format_tokens(model.context_window)
            ),
            styles.meta(),
        )],
        None => vec![Line::styled("  No matching models", styles.dim())],
    };
    let hint = if filter.is_empty() {
        "enter select · esc close"
    } else {
        "enter select · ctrl+u clear · esc close"
    };
    Sheet::new("Select Model", hint)
        .kind(Kind::Session)
        .status(status)
        .search(filter)
        .rows(rows)
        .selected(Some(selected))
        .notes(notes)
}

/// The provider part of a `provider/model` reference.
fn provider(model: &ModelDescription) -> Option<&str> {
    model.model.as_str().split_once('/').map(|(name, _)| name)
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
            let state = match agent.lifecycle {
                AgentLifecycle::Creating => "creating",
                AgentLifecycle::Active => "active",
                AgentLifecycle::Stopping => "stopping",
                AgentLifecycle::Stopped => "stopped",
                AgentLifecycle::Retiring => "retiring",
                AgentLifecycle::Retired => "retired",
            };
            Row::new(
                agent_label(app, &agent.id),
                format!(
                    "{state} · {} · {}",
                    storage_label(agent.mode),
                    plural(agent.sessions.len() as u64, "session")
                ),
            )
            .mark(app.current_agent_id() == Some(&agent.id))
        })
        .collect();
    let notes = agents
        .get(selected)
        .map(|agent| {
            let default_session = agent
                .default_session_id
                .as_ref()
                .map_or_else(|| "none".to_owned(), ToString::to_string);
            let mut notes = vec![Line::styled(
                format!("  Agent {} · default session {default_session}", agent.id),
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
    let hint = if filter.is_empty() {
        "enter select · ctrl+d delete · esc close"
    } else {
        "enter select · ctrl+d delete · ctrl+u clear · esc close"
    };
    Sheet::new("Select Agent", hint)
        .kind(Kind::Session)
        .search(filter)
        .rows(rows)
        .selected(Some(selected))
        .notes(notes)
        .status(status)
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
            Row::new(reasoning_label(*level), reasoning_description(*level))
                .mark(Some(*level) == current)
        })
        .collect();
    let status = plural(rows.len() as u64, "level");
    Sheet::new(
        "Reasoning Level",
        "enter select · shift+tab cycles · esc close",
    )
    .kind(Kind::Session)
    .status(status)
    .rows(rows)
    .selected(Some(selected))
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
    use crate::app::workspace::{display_path, looks_like_path};

    let active = app.active_workspace_path();
    let current_label = active.map_or_else(|| "no workspace".to_owned(), display_path);
    let browsing_label = if picker.directory.is_empty() {
        "—".to_owned()
    } else {
        display_path(&picker.directory)
    };
    let mut body = vec![Line::from(vec![
        Span::styled("  Current ", styles.meta()),
        Span::styled(
            crate::wrap::sanitize(&current_label).into_owned(),
            styles.text(),
        ),
        Span::styled(" · Browsing ", styles.meta()),
        Span::styled(
            crate::wrap::sanitize(&browsing_label).into_owned(),
            styles.dim(),
        ),
    ])];

    if let Some(name) = &picker.creating {
        body.push(Line::from(vec![
            Span::styled("  New folder: ", styles.accent()),
            Span::styled(crate::wrap::sanitize(name).into_owned(), styles.text()),
            Span::styled("▌", styles.accent()),
        ]));
        let mut sheet = Sheet::new("Workspace · New folder", "enter create · esc cancel")
            .body(body)
            .status(if picker.pending.is_some() {
                "Creating…".to_owned()
            } else {
                "mkdir".to_owned()
            });
        if let Some(error) = &picker.error {
            sheet = sheet.notes(vec![Line::styled(
                format!("  {}", crate::wrap::sanitize(error)),
                styles.failure(),
            )]);
        }
        return sheet;
    }

    let entries = picker.rows(active);
    let rows: Vec<Row> = entries
        .iter()
        .map(|row| Row::new(row.label.clone(), row.detail.clone()).mark(row.is_active))
        .collect();
    let status = if picker.pending.is_some() {
        "Loading…".into()
    } else {
        plural(rows.len() as u64, "directory")
    };
    let title = if app.resident.current().is_some() {
        "Workspace"
    } else {
        "Workspace (new session)"
    };
    let mut sheet = Sheet::new(
        title,
        "↑↓ select · → open · ← parent · enter apply · ctrl+n mkdir · ctrl+d clear · esc close",
    )
    .kind(Kind::Column)
    .max_rows(COMPLETION_ROWS)
    .status(status)
    .search(&picker.filter)
    .body(body);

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
    } else if rows.is_empty() && picker.pending.is_none() {
        sheet = sheet.notes(vec![Line::styled(
            "  No matching directories · type a path (e.g. ~/project) to jump",
            styles.dim(),
        )]);
    }
    sheet
        .rows(rows)
        .selected((!entries.is_empty()).then_some(selected.min(entries.len().saturating_sub(1))))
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
        sheet.hint = "Answer submitted · waiting for Host confirmation".into();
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
    let (title, hint) = if approval {
        ("Approval", "enter confirm · y allow · n deny · esc deny")
    } else {
        ("Question", "enter choose · esc cancel turn")
    };
    Sheet::new(title, hint)
        .kind(Kind::Column)
        .body(body)
        .rows(rows)
        .selected(Some(selected))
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

/// The find bar: the query in the title, the match position on the right.
fn find_sheet(query: &str, total: usize, current: usize) -> Sheet {
    let title = if query.is_empty() {
        "Find".to_owned()
    } else {
        format!("Find: {query}")
    };
    let status = match total {
        0 => "no matches".to_owned(),
        _ => format!("{} of {total}", current + 1),
    };
    Sheet::new(title, "enter next · shift+enter previous · esc close").status(status)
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
    use ratatui::style::Modifier;

    let all = inbox::collect_items(app, target_scope);
    let shown = inbox::filter_items(&all, tab, filter);
    let tabs = inbox::tabs_for(&all, target_scope);

    let mut tab_spans = vec![Span::raw("  ")];
    for (idx, (t, label, count)) in tabs.iter().enumerate() {
        if idx > 0 {
            tab_spans.push(Span::styled("  ", styles.faint()));
        }
        let active = t == tab;
        let text = if active {
            format!("[{label} ({count})]")
        } else {
            format!("{label} ({count})")
        };
        let style = if active {
            styles.accent().add_modifier(Modifier::BOLD)
        } else {
            styles.meta()
        };
        tab_spans.push(Span::styled(text, style));
    }

    let selected = selected.min(shown.len().saturating_sub(1));
    let rows: Vec<Row> = shown
        .iter()
        .map(|item| {
            let (glyph, tone) = match (item.channel, item.queue) {
                (InputChannel::User, InputQueue::NextStep) => ("↗", Tone::Accent),
                (InputChannel::User, InputQueue::NextTurn) => ("↳", Tone::Plain),
                (InputChannel::Agent, InputQueue::NextStep) => ("⇥", Tone::Warning),
                (InputChannel::Agent, InputQueue::NextTurn) => ("↳", Tone::Dim),
            };
            let sender = item.sender_label();
            let preview = item.preview();
            let label = format!("{glyph} {sender} → {}  {}", item.target_label, preview);
            let time = item
                .record
                .received_at
                .map(|at| crate::ui::blocks::clock_label(at, crate::ui::blocks::local_zone()));
            let detail = match time {
                Some(ts) => format!("{} · {ts}", item.mode_label()),
                None => item.mode_label().to_owned(),
            };
            Row::new(label, detail).tone(tone)
        })
        .collect();

    let notes = match shown.get(selected) {
        None => vec![Line::styled(
            if all.is_empty() {
                "  Inbox is empty · queued User and Agent messages appear here"
            } else if !filter.trim().is_empty() {
                "  No matching queued messages · ctrl+u clears filter"
            } else {
                "  No queued messages in this tab · press tab to switch scope"
            },
            styles.dim(),
        )],
        Some(item) => {
            let channel = match item.channel {
                InputChannel::User => "User",
                InputChannel::Agent => "Agent",
            };
            let mut meta = format!(
                "  {channel} · {} · {} → {} · {}",
                item.mode_label(),
                item.sender_label(),
                item.target_label,
                item.wait_reason
            );
            if let Some(at) = item.record.received_at {
                meta.push_str(&format!(
                    " · {}",
                    crate::ui::blocks::clock_label(at, crate::ui::blocks::local_zone())
                ));
            }
            let mut lines = vec![Line::styled(meta, styles.meta())];
            let body = if item.is_result_notification() {
                item.preview()
            } else {
                item.record.input.text.clone()
            };
            for line in body.lines().take(2) {
                lines.push(Line::styled(
                    format!("  › {}", truncate(line.trim(), 104)),
                    styles.text(),
                ));
            }
            if body.lines().count() > 2 {
                lines.push(Line::styled(
                    format!(
                        "  … {} more lines · c copy / e edit",
                        body.lines().count() - 2
                    ),
                    styles.faint(),
                ));
            }
            lines
        }
    };

    let status = if shown.len() == all.len() {
        format!("{} queued", all.len())
    } else {
        format!("{} of {}", shown.len(), all.len())
    };
    let hint = if confirm_delete.is_some() {
        "Remove queued message from Host? · y remove · n/esc cancel"
    } else if filtering {
        "type to filter · enter/esc done · ctrl+u clear"
    } else if !filter.is_empty() {
        "tab scope · / filter · ctrl+u clear · e edit · d remove · c copy · enter jump · esc close"
    } else {
        "tab scope · / filter · e edit · d remove · c copy · enter jump · esc close"
    };
    let mut sheet = Sheet::new("Inbox", hint)
        .kind(Kind::Session)
        .status(status)
        .body(vec![Line::from(tab_spans)])
        .rows(rows)
        .selected((!shown.is_empty()).then_some(selected))
        .notes(notes);
    if filtering || !filter.is_empty() {
        sheet = sheet.search(filter);
    }
    sheet
}

/// A live session's state, first on its picker row.
fn live_state(session: &Session) -> Option<String> {
    Some(match session.live_status() {
        LiveStatus::Running => {
            let started = session.live.as_ref()?.started;
            format!("running {}", super::status::minutes(started.elapsed()))
        }
        LiveStatus::Approval => match session.interaction.as_ref()?.request() {
            InteractionRequestData::Approval { .. } => "needs approval",
            InteractionRequestData::ToolInput { .. } => "needs input",
        }
        .to_owned(),
        LiveStatus::Compacting => "compacting".to_owned(),
        LiveStatus::Idle if failed_unseen(session) => "failed".to_owned(),
        LiveStatus::Idle if session.unseen => "new".to_owned(),
        LiveStatus::Idle => return None,
    })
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

fn catalog_state(info: &SessionSummary) -> Option<String> {
    Some(if info.lifecycle != SessionLifecycle::Open {
        match info.lifecycle {
            SessionLifecycle::Closed => "closed",
            _ => "closing",
        }
        .to_owned()
    } else if info.pending_interactions > 0 {
        "needs input".to_owned()
    } else if info.active_turn_id.is_some() {
        "running".to_owned()
    } else if info.block_reason.is_some() {
        "blocked".to_owned()
    } else if info.scheduling == Scheduling::Paused {
        "paused".to_owned()
    } else if info.residency != Residency::Loaded {
        match info.residency {
            Residency::Unloaded => "unloaded",
            Residency::Loading => "loading",
            _ => "unloading",
        }
        .to_owned()
    } else {
        return None;
    })
}

/// What sets one sessions-picker row apart from the others.
struct RowContext {
    agent: Option<String>,
    /// What a live session is doing.
    state: Option<String>,
    current: bool,
    other_workspace: bool,
}

/// Keep the short ID first in the detail column so clipped titles cannot hide it.
fn session_row(info: &SessionSummary, context: &RowContext, now_seconds: i64) -> Row {
    let tone = if overlay::session_title(info).is_some() {
        Tone::Accent
    } else if info
        .first_user_preview
        .as_deref()
        .is_some_and(|text| !text.is_empty())
    {
        Tone::Dim
    } else {
        Tone::Faint
    };
    let mut parts: Vec<String> = (tone != Tone::Faint)
        .then(|| short_session_id(info.id.as_str()).to_owned())
        .into_iter()
        .collect();
    parts.extend(context.agent.iter().chain(&context.state).cloned());
    if context.other_workspace
        && let Some(name) = workspace_name(info)
    {
        parts.push(name.into_owned());
    }
    let age = age_label(info.last_activity_at, now_seconds);
    if !age.is_empty() {
        parts.push(age);
    }
    Row::new(session_label(info), parts.join(" · "))
        .tone(tone)
        .mark(context.current)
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
        while let Some(gp) = parent_of[anc] {
            let has_more_siblings = last_child_of[gp].is_some_and(|last| last > anc);
            stems.push(has_more_siblings);
            anc = gp;
        }
        stems.reverse();

        let mut out = String::new();
        let skipped = stems.len().saturating_sub(MAX_STEMS);
        if skipped > 0 {
            out.push_str("… ");
        }
        for &bar in stems.iter().skip(skipped) {
            out.push_str(if bar { "│  " } else { "   " });
        }
        let is_last = last_child_of[parent] == Some(i);
        out.push_str(if is_last { "└─ " } else { "├─ " });
        prefixes.push(out);
    }
    prefixes
}

/// The selected session's workspace, model, copy provenance and first user input from the catalog.
fn session_preview(app: &App, info: &SessionSummary, styles: Styles) -> Vec<Line<'static>> {
    let mut facts = Vec::new();
    if let Some(workspace) = &info.workspace {
        facts.push(
            super::transcript::home_relative(std::path::Path::new(&workspace.path))
                .display()
                .to_string(),
        );
    }
    facts.push(format!(
        "{} · {}",
        info.model,
        reasoning_label(info.reasoning)
    ));
    let mut lines = vec![Line::styled(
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
        lines.push(Line::styled(
            format!("  Copied from {source_name} @ {anchor}"),
            styles.accent(),
        ));
    }
    if let Some(first) = &info.first_user_preview {
        lines.push(Line::styled(
            format!("  › {}", truncate(first, 110)),
            styles.dim(),
        ));
    }
    lines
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
        assert!(sheet.hint.contains("y allow · n deny"));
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
        assert!(!sheet.hint.contains("allow"));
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
        let sheet = find_sheet("parser", 5, 2);
        assert_eq!(sheet.title, "Find: parser");
        assert_eq!(sheet.status.as_deref(), Some("3 of 5"));
    }

    fn context(current: bool, other_workspace: bool) -> RowContext {
        RowContext {
            agent: None,
            state: None,
            current,
            other_workspace,
        }
    }

    #[test]
    fn a_session_row_marks_the_current_one_and_shows_its_age_not_the_model() {
        let row = session_row(&info(), &context(true, false), now());
        assert_eq!(row.label, "Fix the parser");
        // The same check mark as every picker, not a word.
        assert_eq!(row.mark, Some(true));
        assert_eq!(row.detail, "1acdef · 3h");
        let row = session_row(&info(), &context(false, false), now());
        assert_eq!(row.mark, Some(false));
        assert_eq!(row.detail, "1acdef · 3h");
    }

    #[test]
    fn a_session_id_precedes_agent_state_and_workspace_details() {
        let mut other = info();
        other.workspace = Some(serde_json::from_value(json!({"path":"/work/stockroom"})).unwrap());
        let mut context = context(false, true);
        context.agent = Some("Coder".into());
        context.state = Some("running 0m".into());
        let row = session_row(&other, &context, now());
        assert_eq!(row.detail, "1acdef · Coder · running 0m · stockroom · 3h");
    }

    #[test]
    fn session_labels_use_titles_then_user_previews_then_ids() {
        let mut info = info();
        info.first_user_preview = Some("Investigate network latency".into());
        let row = session_row(&info, &context(false, false), now());
        assert_eq!(row.label, "Fix the parser");
        assert_eq!(row.tone, Tone::Accent);
        let matches = |info: &SessionSummary, text: &str| {
            !overlay::matching_sessions(std::slice::from_ref(info), text).is_empty()
        };
        assert!(matches(&info, "fix parser"));
        assert!(matches(&info, "network latency"));
        assert!(matches(&info, "1acdef"));
        assert!(matches(&info, info.id.as_str()));
        info.title = Some("  ".into());
        let row = session_row(&info, &context(true, false), now());
        assert_eq!(row.label, "Investigate network latency");
        assert_eq!(row.tone, Tone::Dim);
        assert!(row.detail.starts_with("1acdef"));
        info.first_user_preview = None;
        let row = session_row(&info, &context(true, false), now());
        assert_eq!(row.label, "1acdef");
        assert_eq!(row.tone, Tone::Faint);
        assert!(!row.detail.contains("1acdef"));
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
            "model":"cus-oai/gpt-6-luna","api":"responses","context_window":400_000,"supported_reasoning":["low"],"supports_tools":true
        })).unwrap();
        assert_eq!(provider(&model), Some("cus-oai"));
        assert_eq!(model_details(&model), "cus-oai/gpt-6-luna · 400k context");
        let bare: ModelDescription = serde_json::from_value(json!({"model":"x","api":"responses","context_window":32000,"supported_reasoning":[],"supports_tools":true})).unwrap();
        assert_eq!(provider(&bare), None);
        assert_eq!(model_details(&bare), "x · 32k context");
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
        // Root floats to top because grandchild was active at 04:00; Child A precedes Child B for the same reason.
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

        // Filtering out Root leaves Child A without a dangling connector, while Grandchild still connects to Child A.
        let filtered = vec![&child_a, &grandchild];
        assert_eq!(session_tree_prefixes(&filtered), ["", "└─ "]);
    }
}
