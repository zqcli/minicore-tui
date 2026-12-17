//! Model, network, agent, and command-palette filtering and completion rows.

use minicore_host_core::{AgentSummary, DIRECT_NETWORK, ModelDescription, NetworkDescription};

use crate::app::picker::fuzzy_match;
use crate::app::{App, commands};
use crate::ui::sheets;

pub fn network_description(network: &NetworkDescription) -> Option<&str> {
    network
        .description
        .as_deref()
        .map(str::trim)
        .filter(|desc| !desc.is_empty())
        .or((network.name == DIRECT_NETWORK).then_some("Direct connection (no proxy)"))
}

/// The outbound network choices matching `filter` (by name, description, or proxy).
pub fn matching_networks<'a>(
    choices: &'a [NetworkDescription],
    filter: &str,
) -> impl Iterator<Item = &'a NetworkDescription> {
    let query = filter.trim();
    choices.iter().filter(move |choice| {
        fuzzy_match(&choice.name, query)
            || network_description(choice).is_some_and(|desc| fuzzy_match(desc, query))
            || choice
                .proxy
                .as_deref()
                .is_some_and(|proxy| fuzzy_match(proxy, query))
    })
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

    /// Keep keyboard selection and the displayed palette in exactly the same order.
    pub fn palette_commands(&self, query: &str) -> Vec<(String, &str, String)> {
        let mut rows: Vec<_> = commands::filter(query, &self.catalog.templates)
            .into_iter()
            .map(|c| (c.name.to_owned(), c.args, c.description.to_owned()))
            .collect();
        for (id, command) in self.catalog.extensions.commands() {
            let name = format!("{id}:{}", command.name);
            if crate::app::picker::fuzzy_match(&name, query) {
                rows.push((
                    name,
                    "",
                    crate::app::filter_list::sanitize_single_line(&command.description),
                ));
            }
        }
        rows.extend(
            self.panels
                .choices(query)
                .into_iter()
                .map(|(key, label)| (key.slash_command()[1..].to_owned(), "", label)),
        );
        rows.sort_by_key(|(name, ..)| (name != query, !name.starts_with(query)));
        rows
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
        self.palette_commands(query)
            .into_iter()
            .map(|(name, args, description)| {
                let mut detail = if args.is_empty() {
                    description
                } else {
                    format!("{args} — {description}")
                };
                if let Some(current) = self.current_value(&name) {
                    detail = format!("now {current} · {detail}");
                }
                (name, detail)
            })
            .collect()
    }

    /// Borrow Host profiles; an empty catalog keeps the built-in direct choice.
    pub fn network_choices(&self) -> &[NetworkDescription] {
        use std::sync::LazyLock;

        static DIRECT: LazyLock<NetworkDescription> = LazyLock::new(|| NetworkDescription {
            name: DIRECT_NETWORK.to_owned(),
            description: None,
            is_default: true,
            proxy: None,
            no_proxy: None,
            has_ca_cert: false,
            connect_timeout_ms: None,
            available: true,
            unavailable_reason: None,
        });
        match self.catalog.networks.as_slice() {
            [] => std::slice::from_ref(&*DIRECT),
            networks => networks,
        }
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
                .selectable_models()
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
                .iter()
                .map(|choice| {
                    let detail = network_description(choice)
                        .or(choice.proxy.as_deref())
                        .unwrap_or("Configured outbound profile");
                    (choice.name.clone(), detail.to_owned())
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
                ("key", "Rotate the access key (generated keys only)"),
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
