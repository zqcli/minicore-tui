use minicore_host_core::{DIRECT_NETWORK, ModelDescription, ProviderApi};
use minicore_host_protocol::{AgentLifecycle, ReasoningPreference};
use ratatui::text::Line;

use super::{
    agent_label, reasoning_description, reasoning_label, session_label, short_session_id,
    storage_label,
};
use crate::app::App;
use crate::app::overlay::{self, matching_models};
use crate::ui::blocks::plural;
use crate::ui::panel::{Cell, ColumnSpec, FilterBar, FooterItem, Row, Sheet, Tone, truncate};
use crate::ui::theme::Styles;

pub(super) fn models_sheet(app: &App, filter: &str, selected: usize, styles: Styles) -> Sheet {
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
                format!("{} ctx", crate::ui::format_tokens(model.context_window)),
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
                .catalog
                .providers
                .iter()
                .find(|provider| provider.name == model.provider)
                .map(|provider| match &provider.api {
                    ProviderApi::Responses => "responses",
                    ProviderApi::ChatCompletions => "chat",
                    ProviderApi::Extension(id) => id.as_str(),
                    ProviderApi::External(id) => id.as_str(),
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

pub(super) fn network_sheet(app: &App, filter: &str, selected: usize, styles: Styles) -> Sheet {
    let all = app.network_choices();
    let shown: Vec<_> = overlay::matching_networks(all, filter).collect();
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
            let description = overlay::network_description(choice);
            let desc = description
                .or(choice.proxy.as_deref())
                .unwrap_or("Configured outbound profile");
            let tag_cell = if !choice.available {
                Cell::with_glyph("✕ ", Tone::Failure, "unavailable", Tone::Failure)
            } else if is_active && has_override {
                Cell::with_glyph("● ", Tone::Accent, "override", Tone::Accent)
            } else if is_default {
                Cell::new("default", Tone::Faint)
            } else if choice.proxy.is_some() && description.is_some() {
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
            if let Some(desc) = overlay::network_description(choice) {
                summary_parts.push(desc.to_owned());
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
            } else if choice.name == DIRECT_NETWORK {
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
pub(super) fn provider(model: &ModelDescription) -> Option<&str> {
    (!model.provider.is_empty())
        .then_some(model.provider.as_str())
        .or_else(|| model.model.as_str().split_once('/').map(|(name, _)| name))
}

pub(super) fn agents_sheet(app: &App, filter: &str, selected: usize, styles: Styles) -> Sheet {
    let agents = overlay::matching_agents(&app.catalog.agents, filter);
    let status = if agents.len() == app.catalog.agents.len() {
        plural(app.catalog.agents.len() as u64, "agent")
    } else {
        format!("{} of {}", agents.len(), app.catalog.agents.len())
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

    let max_agent_notes = if agents.iter().any(|agent| agent.deletion.is_some()) {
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

pub(super) fn reasoning_sheet(app: &App, selected: usize) -> Sheet {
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
