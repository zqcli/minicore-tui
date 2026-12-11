//! Model, network, agent, and command-palette filtering and completion rows.

use minicore_host_core::{AgentSummary, ModelDescription};

use crate::app::picker::fuzzy_match;
use crate::app::{App, commands};
use crate::ui::sheets;

/// One selectable entry inside the `/network` bottom sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkChoice {
    pub name: String,
    pub description: Option<String>,
    pub proxy: Option<String>,
    pub no_proxy: Option<String>,
    pub has_ca_cert: bool,
    pub connect_timeout_ms: Option<u64>,
    pub is_direct: bool,
    pub available: bool,
    pub unavailable_reason: Option<String>,
}

/// The outbound network choices matching `filter` (by name, description, or proxy).
pub fn matching_networks<'a>(choices: &'a [NetworkChoice], filter: &str) -> Vec<&'a NetworkChoice> {
    let query = filter.trim();
    choices
        .iter()
        .filter(|choice| {
            if query.is_empty() {
                return true;
            }
            fuzzy_match(&choice.name, query)
                || choice
                    .description
                    .as_deref()
                    .is_some_and(|desc| fuzzy_match(desc, query))
                || choice
                    .proxy
                    .as_deref()
                    .is_some_and(|proxy| fuzzy_match(proxy, query))
        })
        .collect()
}

/// The models whose id fuzzy-matches `filter`, in catalog order.
pub fn matching_models<'a>(
    models: &'a [ModelDescription],
    filter: &str,
) -> Vec<&'a ModelDescription> {
    models
        .iter()
        .filter(|model| fuzzy_match(model.model.as_str(), filter.trim()))
        .collect()
}

pub fn matching_agents<'a>(agents: &'a [AgentSummary], filter: &str) -> Vec<&'a AgentSummary> {
    let query = filter.to_lowercase();
    agents
        .iter()
        .filter(|agent| {
            format!("{} {}", agent.name, agent.id)
                .to_lowercase()
                .contains(&query)
        })
        .collect()
}

impl App {
    /// The command name typed after `/` while the draft is a one-line command.
    pub fn palette_query(&self) -> Option<&str> {
        let text = self.composer.text();
        if !commands::is_command_line(text) {
            return None;
        }
        let (name, _) = commands::parse(text)?;
        if name == "cmd" && self.template_query().is_none() {
            return None;
        }
        Some(name)
    }

    /// Lookup mode for the canonical prefix and the menu entry. A space
    /// after a template name leaves lookup mode so the draft accepts arguments.
    pub fn template_query(&self) -> Option<&str> {
        let text = self.composer.text();
        if !commands::is_command_line(text) {
            return None;
        }
        let rest = text.strip_prefix('/')?;
        if rest == "cmd" {
            return Some("");
        }
        let (prefix, tail) = rest.split_once(char::is_whitespace)?;
        let query = tail.trim_start_matches([' ', '\t']);
        (matches!(prefix, "cmd" | "command") && !query.contains(char::is_whitespace))
            .then_some(query)
    }

    /// The command and the partial argument while the draft is `/name arg`
    /// for a command whose argument completes.
    pub fn palette_arg(&self) -> Option<(&str, &str)> {
        let text = self.composer.text();
        if !commands::is_command_line(text) {
            return None;
        }
        let (name, rest) = text.strip_prefix('/')?.split_once(char::is_whitespace)?;
        matches!(
            name,
            "model" | "reasoning" | "network" | "theme" | "approval" | "remote"
        )
        .then_some((name, rest.trim()))
    }

    /// The command list's rows as `(name, description)`: the commands for the
    /// typed name, or the values the command accepts for its argument.
    pub fn palette_rows(&self) -> Vec<(String, String)> {
        if let Some(query) = self.template_query() {
            return commands::template_filter(&self.catalog.templates, query)
                .into_iter()
                .map(|entry| {
                    (
                        entry.name.to_owned(),
                        format!("{} {}", entry.args, entry.description)
                            .trim()
                            .to_owned(),
                    )
                })
                .collect();
        }
        if let Some((name, filter)) = self.palette_arg() {
            return self.arg_rows(name, filter);
        }
        let Some(query) = self.palette_query() else {
            return Vec::new();
        };
        commands::filter(query, &self.catalog.templates)
            .into_iter()
            .map(|command| {
                let mut detail = if command.args.is_empty() {
                    command.description.to_owned()
                } else {
                    format!("{} — {}", command.args, command.description)
                };
                if let Some(current) = self.current_value(command.name) {
                    detail = format!("now {current} · {detail}");
                }
                (command.name.to_owned(), detail)
            })
            .collect()
    }

    /// Every selectable outbound network profile (`direct` plus every named
    /// profile reported by Host `network.list`).
    pub fn network_choices(&self) -> Vec<NetworkChoice> {
        if self.catalog.networks.is_empty() {
            return vec![NetworkChoice {
                name: minicore_host_core::DIRECT_NETWORK.to_owned(),
                description: Some("Direct connection (no proxy)".to_owned()),
                proxy: None,
                no_proxy: None,
                has_ca_cert: false,
                connect_timeout_ms: None,
                is_direct: true,
                available: true,
                unavailable_reason: None,
            }];
        }
        self.catalog
            .networks
            .iter()
            .map(|net| {
                let is_direct = net.name == minicore_host_core::DIRECT_NETWORK;
                let description = net
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| is_direct.then(|| "Direct connection (no proxy)".to_owned()));
                NetworkChoice {
                    name: net.name.clone(),
                    description,
                    proxy: net.proxy.clone(),
                    no_proxy: net.no_proxy.clone(),
                    has_ca_cert: net.has_ca_cert,
                    connect_timeout_ms: net.connect_timeout_ms,
                    is_direct,
                    available: net.available,
                    unavailable_reason: net.unavailable_reason.clone(),
                }
            })
            .collect()
    }

    /// The value a setting command would change, shown before it runs.
    pub(crate) fn current_value(&self, name: &str) -> Option<String> {
        match name {
            "model" => self.model_id().map(str::to_owned),
            "reasoning" => self
                .reasoning()
                .map(|level| sheets::reasoning_label(level).to_owned()),
            "network" => Some(self.effective_network().to_owned()),
            "approval" => self
                .resident
                .current()
                .map(|session| approval_label(session.info.config.execution.approval).to_owned()),
            "theme" => Some(
                match self.view.theme {
                    crate::config::ThemeKind::Dark => "dark",
                    crate::config::ThemeKind::Light => "light",
                }
                .to_owned(),
            ),
            _ => None,
        }
    }

    fn arg_rows(&self, name: &str, filter: &str) -> Vec<(String, String)> {
        let described = |values: &[(&str, &str)]| -> Vec<(String, String)> {
            values
                .iter()
                .map(|(value, detail)| ((*value).to_owned(), (*detail).to_owned()))
                .collect()
        };
        let mut rows: Vec<(String, String)> = match name {
            "model" => self
                .catalog
                .models
                .iter()
                .map(|model| (model.model.to_string(), sheets::model_details(model)))
                .collect(),
            "reasoning" => self
                .reasoning_levels()
                .iter()
                .map(|level| {
                    (
                        sheets::reasoning_label(*level).to_owned(),
                        sheets::reasoning_description(*level).to_owned(),
                    )
                })
                .collect(),
            "network" => self
                .network_choices()
                .into_iter()
                .map(|choice| {
                    let detail = choice
                        .description
                        .or(choice.proxy)
                        .unwrap_or_else(|| "Configured outbound profile".to_owned());
                    (choice.name, detail)
                })
                .collect(),
            "theme" => described(&[
                ("dark", "Light text on a dark terminal"),
                ("light", "Dark text on a light terminal"),
            ]),
            "approval" => described(&[
                ("ask", "Ask before mutating or outside-workspace tool calls"),
                (
                    "auto",
                    "Run inside- and outside-workspace tool calls without asking",
                ),
            ]),
            "remote" => described(&[
                (
                    "on",
                    "Start remote WSS/WS server and show connection overlay",
                ),
                (
                    "off",
                    "Cancel startup or stop remote access and restore terminal control",
                ),
                ("key", "Generate a fresh one-time access key"),
            ]),
            _ => unreachable!(),
        };
        rows.retain(|(value, _)| fuzzy_match(value, filter));
        rows.sort_by_key(|(value, _)| (value != filter, !value.starts_with(filter)));
        rows
    }

    /// Where the whitespace-delimited word before the cursor begins.
    pub(in crate::app) fn word_start(&self) -> usize {
        self.composer.text()[..self.composer.cursor()]
            .char_indices()
            .rfind(|(_, ch)| ch.is_whitespace())
            .map_or(0, |(at, ch)| at + ch.len_utf8())
    }
}

pub(crate) fn approval_label(mode: minicore_host_protocol::ApprovalMode) -> &'static str {
    match mode {
        minicore_host_protocol::ApprovalMode::Ask => "ask",
        minicore_host_protocol::ApprovalMode::Auto => "auto",
    }
}
