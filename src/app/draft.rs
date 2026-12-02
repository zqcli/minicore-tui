//! Selections for a new Session and committed settings of the current Session.

use super::App;
use minicore_host_protocol::*;

impl App {
    pub fn model_id(&self) -> Option<&str> {
        self.resident
            .current()
            .map(|s| s.info.config.model.as_str())
            .or_else(|| self.launch.model.as_ref().map(ModelRef::as_str))
    }
    pub fn reasoning(&self) -> Option<ReasoningPreference> {
        self.resident
            .current()
            .map(|s| s.info.config.reasoning)
            .or(self.launch.reasoning)
    }
    pub fn reasoning_levels(&self) -> Vec<ReasoningPreference> {
        self.selected_model_description()
            .map(|model| model.supported_reasoning.clone())
            .unwrap_or_default()
    }
    pub(super) fn set_model(&mut self, model: ModelRef) {
        let switching = self.model_id() != Some(model.as_str());
        let target_reasoning = switching
            .then(|| {
                self.models
                    .iter()
                    .find(|desc| desc.model == model)
                    .map(minicore_host_core::ModelDescription::effective_default_reasoning)
            })
            .flatten();
        if self.resident.current().is_some() {
            self.update_session(SessionConfigPatch {
                model: Some(model),
                reasoning: target_reasoning,
                ..Default::default()
            });
        } else {
            self.launch.model = Some(model);
            if let Some(reasoning) = target_reasoning {
                self.launch.reasoning = Some(reasoning);
            }
        }
    }
    pub(super) fn set_reasoning(&mut self, reasoning: ReasoningPreference) {
        if self.resident.current().is_some() {
            self.update_session(SessionConfigPatch {
                reasoning: Some(reasoning),
                ..Default::default()
            });
        } else {
            self.launch.reasoning = Some(reasoning);
        }
    }
    /// Provider name of the active session/draft model, when declared by Host.
    pub fn current_provider_name(&self) -> Option<&str> {
        self.selected_model_description()
            .and_then(|model| model.provider.as_deref())
    }
    /// Read-only provider summary for the active session/draft model, if any.
    pub fn current_provider(&self) -> Option<&minicore_host_core::ProviderDescription> {
        let name = self.current_provider_name()?;
        self.providers.iter().find(|provider| provider.name == name)
    }
    /// Configured default outbound network for the active model's provider
    /// (`provider.network > host.default_network > "direct"`).
    pub fn model_default_network(&self) -> &str {
        self.current_provider()
            .map(|provider| provider.default_network.as_str())
            .or_else(|| {
                self.host_resources
                    .as_ref()
                    .map(|resources| resources.default_network.as_str())
            })
            .or_else(|| {
                self.networks
                    .iter()
                    .find(|network| network.is_default)
                    .map(|network| network.name.as_str())
            })
            .unwrap_or(minicore_host_core::DIRECT_NETWORK)
    }
    /// Currently effective outbound network for the active model's provider
    /// (`provider runtime override > host runtime override > configured default`).
    pub fn effective_network(&self) -> &str {
        self.current_provider()
            .map(|provider| provider.active_network.as_str())
            .or_else(|| {
                self.host_resources
                    .as_ref()
                    .and_then(|resources| resources.active_network.as_deref())
            })
            .or_else(|| {
                self.networks
                    .iter()
                    .find(|network| network.is_active)
                    .map(|network| network.name.as_str())
            })
            .unwrap_or_else(|| self.model_default_network())
    }
    /// True when the effective outbound network differs from the configured default
    /// (or a Host-wide runtime override is active).
    pub fn has_network_override(&self) -> bool {
        if let Some(provider) = self.current_provider() {
            provider.active_network != provider.default_network
        } else {
            self.host_resources
                .as_ref()
                .is_some_and(|resources| resources.active_network.is_some())
                || self.networks.iter().any(|network| network.is_active)
        }
    }
    pub(super) fn set_network(&mut self, profile: Option<String>) {
        let provider = self
            .current_provider()
            .map(|provider| provider.name.clone());
        let network = match profile {
            None => None,
            Some(raw) => match super::commands::resolve_network(&self.networks, &raw) {
                Ok(name) => Some(name),
                Err(error) => {
                    self.notice(super::NoticeLevel::Error, error);
                    return;
                }
            },
        };
        let request = NetworkSelectRequest { provider, network };
        self.tasks.spawn(super::tasks::select_network(
            self.client.clone(),
            self.tx.clone(),
            request,
        ));
    }
    pub(super) fn on_network_selected(
        &mut self,
        outcome: Result<Box<super::NetworkSelected>, String>,
    ) {
        match outcome {
            Ok(updated) => {
                if let Some(providers) = updated.providers {
                    self.providers = providers;
                }
                if let Some(networks) = updated.networks {
                    self.networks = networks;
                }
                if let Some(resources) = updated.host_resources {
                    self.host_resources = Some(resources);
                }
                let result = &updated.result;
                let scope = match &result.provider {
                    Some(provider) => format!(" ({provider})"),
                    None => String::new(),
                };
                if result.active_network.is_none() {
                    self.flash_text(format!(
                        "Network{scope}: {} (default)",
                        result.effective_network
                    ));
                } else {
                    let desc = self
                        .networks
                        .iter()
                        .find(|net| net.name == result.effective_network)
                        .and_then(|net| net.description.as_deref())
                        .map(str::trim)
                        .filter(|desc| !desc.is_empty());
                    let msg = match desc {
                        Some(desc) => {
                            format!("Network{scope}: {} · {desc}", result.effective_network)
                        }
                        None => format!("Network{scope}: {}", result.effective_network),
                    };
                    self.flash_text(msg);
                }
            }
            Err(error) => self.notice(super::NoticeLevel::Error, error),
        }
    }
    pub fn web_search(&self) -> Option<WebSearchMode> {
        use minicore_host_core::{OpenAiModelApi, OpenAiWebSearch};
        let current = self.resident.current();
        let model = self.selected_model_description();
        if model.is_some_and(|model| model.api != OpenAiModelApi::Responses) {
            return None;
        }
        current
            .map_or(self.launch.web_search, |session| {
                session.info.config.web_search
            })
            .or_else(|| {
                model?.web_search.map(|mode| match mode {
                    OpenAiWebSearch::Live => WebSearchMode::Live,
                    OpenAiWebSearch::Cached => WebSearchMode::Cached,
                })
            })
    }

    fn selected_model_description(&self) -> Option<&minicore_host_core::ModelDescription> {
        self.models
            .iter()
            .find(|model| Some(model.model.as_str()) == self.model_id())
    }

    pub(super) fn set_web_search(&mut self, mode: Option<WebSearchMode>) {
        let mode = mode.unwrap_or_else(|| match self.web_search() {
            Some(WebSearchMode::Live | WebSearchMode::Cached) => WebSearchMode::Off,
            _ => WebSearchMode::Live,
        });
        if mode != WebSearchMode::Off
            && self
                .selected_model_description()
                .is_some_and(|model| model.api != minicore_host_core::OpenAiModelApi::Responses)
        {
            self.notice(
                super::NoticeLevel::Usage,
                "Web search requires a Responses model",
            );
            return;
        }
        if self.resident.current().is_some() {
            self.update_session(SessionConfigPatch {
                web_search: Some(mode),
                ..Default::default()
            });
        } else {
            self.launch.web_search = Some(mode);
        }
    }

    pub(super) fn creation_overrides(&self) -> SessionOverrides {
        SessionOverrides(SessionConfigPatch {
            model: self.launch.model.clone(),
            reasoning: self.launch.reasoning,
            web_search: self.launch.web_search,
            workspace: match &self.launch_workspace {
                Some(path) => NullablePatch::Set(WorkspaceRef {
                    path: path.to_string_lossy().into_owned(),
                }),
                None => NullablePatch::Clear,
            },
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::NativeHost;

    #[tokio::test(start_paused = true)]
    async fn an_unopened_agent_displays_only_explicit_launch_settings() {
        let fixture = NativeHost::new().await;
        let (tx, _) = tokio::sync::mpsc::channel(crate::app::tasks::MESSAGE_CAPACITY);
        let mut app = App::new(fixture.client.clone(), tx, std::path::PathBuf::from("."));
        app.selected_agent = Some(fixture.target.agent_id.clone());
        assert_eq!(app.model_id(), None);
        assert_eq!(app.reasoning(), None);
        assert!(app.reasoning_levels().is_empty());
        app.launch.model = Some("fixture/explicit".parse().unwrap());
        app.launch.reasoning = Some(ReasoningPreference::Low);
        assert_eq!(app.model_id(), Some("fixture/explicit"));
        assert_eq!(app.reasoning(), Some(ReasoningPreference::Low));
        drop(app);
        fixture.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn committed_session_settings_and_the_native_model_catalog_control_the_picker() {
        use minicore_host_core::ModelDescription;
        let fixture = NativeHost::new().await;
        let client = fixture.client.session(fixture.target.clone());
        let info = client.info(CallOptions::default()).await.unwrap();
        let state = client.state(CallOptions::default()).await.unwrap();
        let model = info.config.model.clone();
        let reasoning = info.config.reasoning;
        let (tx, _) = tokio::sync::mpsc::channel(crate::app::tasks::MESSAGE_CAPACITY);
        let mut app = App::new(fixture.client.clone(), tx, std::path::PathBuf::from("."));
        app.launch.model = Some("fixture/next-session".parse().unwrap());
        app.launch.reasoning = Some(ReasoningPreference::High);
        app.resident
            .insert(crate::app::Session::new(info, state, 1, client));
        app.resident.select(Some(1));
        assert_eq!(app.model_id(), Some(model.as_str()));
        assert_eq!(app.reasoning(), Some(reasoning));
        let description: ModelDescription = serde_json::from_value(serde_json::json!({
            "model":model,"api":"responses","context_window":1000,
            "supported_reasoning":["low","high"],"supports_tools":true
        }))
        .unwrap();
        app.models = vec![description];
        assert_eq!(
            app.reasoning_levels(),
            [ReasoningPreference::Low, ReasoningPreference::High]
        );
        drop(app);
        fixture.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn switching_model_uses_target_default_reasoning_instead_of_inheriting_previous() {
        use minicore_host_core::{ModelDescription, OpenAiModelApi};
        let fixture = NativeHost::new().await;
        let (tx, _) = tokio::sync::mpsc::channel(crate::app::tasks::MESSAGE_CAPACITY);
        let mut app = App::new(fixture.client.clone(), tx, std::path::PathBuf::from("."));
        app.models = vec![
            ModelDescription {
                model: "p/alpha".parse().unwrap(),
                provider: Some("p".into()),
                api: OpenAiModelApi::Responses,
                context_window: 128_000,
                supported_reasoning: vec![
                    ReasoningPreference::Auto,
                    ReasoningPreference::High,
                    ReasoningPreference::Max,
                ],
                default_reasoning: Some(ReasoningPreference::High),
                supports_tools: true,
                web_search: None,
            },
            ModelDescription {
                model: "p/beta".parse().unwrap(),
                provider: Some("p".into()),
                api: OpenAiModelApi::Responses,
                context_window: 128_000,
                supported_reasoning: vec![
                    ReasoningPreference::Auto,
                    ReasoningPreference::Low,
                    ReasoningPreference::Medium,
                    ReasoningPreference::High,
                ],
                default_reasoning: Some(ReasoningPreference::Medium),
                supports_tools: true,
                web_search: None,
            },
            ModelDescription {
                model: "p/gamma".parse().unwrap(),
                provider: Some("p".into()),
                api: OpenAiModelApi::ChatCompletions,
                context_window: 64_000,
                supported_reasoning: vec![ReasoningPreference::Low, ReasoningPreference::High],
                default_reasoning: None,
                supports_tools: true,
                web_search: None,
            },
        ];
        // Start on alpha with Max manually chosen.
        app.set_model("p/alpha".parse().unwrap());
        assert_eq!(app.reasoning(), Some(ReasoningPreference::High));
        app.set_reasoning(ReasoningPreference::Max);
        assert_eq!(app.reasoning(), Some(ReasoningPreference::Max));

        // Switching to beta applies beta's default_reasoning (Medium), not alpha's Max.
        app.set_model("p/beta".parse().unwrap());
        assert_eq!(app.model_id(), Some("p/beta"));
        assert_eq!(app.reasoning(), Some(ReasoningPreference::Medium));

        // Switching to gamma (no default_reasoning, no Auto) picks its first supported level (Low).
        app.set_model("p/gamma".parse().unwrap());
        assert_eq!(app.model_id(), Some("p/gamma"));
        assert_eq!(app.reasoning(), Some(ReasoningPreference::Low));

        drop(app);
        fixture.finish().await;
    }
}
