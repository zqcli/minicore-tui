//! Selections for a new Session and committed settings of the current Session.

use super::{App, state::ExtensionsState};
use minicore_host_protocol::*;

impl App {
    pub fn model_id(&self) -> Option<&str> {
        self.resident
            .current()
            .map(|s| s.info.config.model.as_str())
            .or_else(|| self.catalog.launch.model.as_ref().map(ModelRef::as_str))
    }
    /// Execution backend source (`native` or an external agent like `agy`) of
    /// the current Session or selected Agent.
    pub fn active_agent_source(&self) -> AgentSource {
        if let Some(session) = self.resident.current() {
            return session.info.config.source.clone();
        }
        self.current_agent_id()
            .and_then(|id| self.catalog.agents.iter().find(|agent| &agent.id == id))
            .map(|agent| agent.source.clone())
            .unwrap_or(AgentSource::Native)
    }
    /// Whether any configured Agent uses a non-native backend.
    pub fn has_external_agents(&self) -> bool {
        self.catalog
            .agents
            .iter()
            .any(|agent| !agent.source.is_native())
    }
    /// Capability declaration reported by Host `host.extensions` for `source`, when loaded.
    pub fn external_agent_capability(
        &self,
        source: &AgentSource,
    ) -> Option<&ExternalAgentCapabilityDescription> {
        let AgentSource::External(id) = source else {
            return None;
        };
        let ExtensionsState::Ready(snapshot) = &self.catalog.extensions else {
            return None;
        };
        snapshot.external_agents.iter().find(|cap| &cap.id == id)
    }
    /// Whether any configured external Agent supports Host quota queries.
    pub fn has_quota_capable_external_agents(&self) -> bool {
        match &self.catalog.extensions {
            ExtensionsState::Ready(snapshot) => self.catalog.agents.iter().any(|agent| {
                let AgentSource::External(id) = &agent.source else {
                    return false;
                };
                snapshot
                    .external_agents
                    .iter()
                    .any(|cap| &cap.id == id && cap.supports_quota)
            }),
            ExtensionsState::Loading | ExtensionsState::Failed(_) => self.has_external_agents(),
        }
    }
    /// Models selectable for an Agent/Session with execution backend `source`.
    ///
    /// - `AgentSource::Native` excludes models backed by external agents.
    /// - External agents (`agy`, etc.) may only select models
    ///   backed by a provider targeting that exact source.
    pub fn selectable_models_for(
        &self,
        source: &AgentSource,
    ) -> Vec<minicore_host_core::ModelDescription> {
        self.catalog
            .models
            .iter()
            .filter(|model| {
                match self
                    .catalog
                    .providers
                    .iter()
                    .find(|provider| provider.name == model.provider)
                {
                    Some(provider) => provider.api.compatible_with_source(source),
                    // Minimal test fixtures without provider entries remain usable for native sessions.
                    None => source.is_native(),
                }
            })
            .cloned()
            .collect()
    }
    /// Models selectable for the current Agent/Session.
    pub fn selectable_models(&self) -> Vec<minicore_host_core::ModelDescription> {
        let source = self.active_agent_source();
        self.selectable_models_for(&source)
    }
    pub fn reasoning(&self) -> Option<ReasoningPreference> {
        self.resident
            .current()
            .map(|s| s.info.config.reasoning)
            .or(self.catalog.launch.reasoning)
    }
    pub fn reasoning_levels(&self) -> Vec<ReasoningPreference> {
        self.selected_model_description()
            .map(|model| model.supported_reasoning.clone())
            .unwrap_or_default()
    }
    pub(super) fn model_patch(&self, current: Option<&str>, model: ModelRef) -> SessionConfigPatch {
        let reasoning = (current != Some(model.as_str()))
            .then(|| {
                self.catalog
                    .models
                    .iter()
                    .find(|desc| desc.model == model)
                    .map(minicore_host_core::ModelDescription::effective_default_reasoning)
            })
            .flatten();
        SessionConfigPatch {
            model: Some(model),
            reasoning,
            ..Default::default()
        }
    }
    pub(super) fn set_model(&mut self, model: ModelRef) {
        let patch = self.model_patch(self.model_id(), model);
        if self.resident.current().is_some() {
            self.update_session(patch);
        } else {
            self.catalog.launch.model = patch.model;
            if let Some(reasoning) = patch.reasoning {
                self.catalog.launch.reasoning = Some(reasoning);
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
            self.catalog.launch.reasoning = Some(reasoning);
        }
    }
    /// Provider name of the active session/draft model, when declared by Host.
    pub fn current_provider_name(&self) -> Option<&str> {
        self.selected_model_description()
            .map(|model| model.provider.as_str())
            .filter(|name| !name.is_empty())
    }
    /// Read-only provider summary for the active session/draft model, if any.
    pub fn current_provider(&self) -> Option<&minicore_host_core::ProviderDescription> {
        let name = self.current_provider_name()?;
        self.catalog
            .providers
            .iter()
            .find(|provider| provider.name == name)
    }
    /// Host marks `selected_network` (its configured default) in the network catalog.
    pub(super) fn host_default_network(&self) -> &str {
        self.catalog
            .networks
            .iter()
            .find(|network| network.is_default)
            .map_or(minicore_host_core::DIRECT_NETWORK, |network| {
                network.name.as_str()
            })
    }
    /// Configured default outbound network for the active model's provider.
    pub fn model_default_network(&self) -> &str {
        self.current_provider().map_or_else(
            || self.host_default_network(),
            |provider| provider.default_network.as_str(),
        )
    }
    /// Currently effective outbound network for the active model's provider
    /// (`provider runtime override > configured default`).
    pub fn effective_network(&self) -> &str {
        self.current_provider().map_or_else(
            || self.host_default_network(),
            |provider| provider.active_network.as_str(),
        )
    }
    /// True when the active provider's effective outbound network differs from
    /// its configured default.
    pub fn has_network_override(&self) -> bool {
        self.current_provider()
            .is_some_and(|provider| provider.active_network != provider.default_network)
    }
    pub(super) fn set_network(&mut self, profile: Option<String>) {
        if !self.feedback.ready {
            self.notice(super::NoticeLevel::Info, "Host is starting");
            return;
        }
        let provider = self
            .current_provider()
            .map(|provider| provider.name.clone());
        let network = match profile {
            None => None,
            Some(raw) => match super::commands::resolve_network(&self.catalog.networks, &raw) {
                Ok(name) => Some(name),
                Err(error) => {
                    self.notice(super::NoticeLevel::Error, error);
                    return;
                }
            },
        };
        let request = NetworkSelectRequest { provider, network };
        self.host.tasks.spawn(super::tasks::select_network(
            self.host.client.clone(),
            self.host.tx.clone(),
            self.catalog.configuration_reads.clone(),
            request,
        ));
    }
    pub(super) fn on_network_selected(
        &mut self,
        outcome: Result<Box<super::NetworkSelected>, String>,
    ) {
        let updated = match outcome {
            Ok(updated) => updated,
            Err(error) => return self.error(error),
        };
        let result = updated.result;
        let scope = result
            .provider
            .map_or_else(String::new, |provider| format!(" ({provider})"));
        let effective = result.effective_network;
        let mut message = format!("Network{scope}: {effective}");
        if result.active_network.is_none() {
            message.push_str(" (default)");
        }
        match updated.config {
            Ok(config) => self.install_configuration(config),
            Err(error) => {
                return self.error(format!(
                    "Network updated; config refresh failed\n{message}\n{error}"
                ));
            }
        }
        if result.active_network.is_some()
            && let Some(desc) = self
                .catalog
                .networks
                .iter()
                .find(|net| net.name == effective)
                .and_then(|net| net.description.as_deref().map(str::trim))
                .filter(|desc| !desc.is_empty())
        {
            message.push_str(" · ");
            message.push_str(desc);
        }
        self.flash_text(message);
    }
    pub fn web_search(&self) -> Option<WebSearchMode> {
        let current = self.resident.current();
        let model = self.selected_model_description();
        if model.is_some_and(|model| !model.supports_web_search) {
            return None;
        }
        current
            .map_or(self.catalog.launch.web_search, |session| {
                session.info.config.web_search
            })
            .or_else(|| model?.web_search)
    }

    fn selected_model_description(&self) -> Option<&minicore_host_core::ModelDescription> {
        self.catalog
            .models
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
                .is_some_and(|model| !model.supports_web_search)
        {
            self.notice(
                super::NoticeLevel::Usage,
                "Web search is not supported by this model",
            );
            return;
        }
        if self.resident.current().is_some() {
            self.update_session(SessionConfigPatch {
                web_search: Some(mode),
                ..Default::default()
            });
        } else {
            self.catalog.launch.web_search = Some(mode);
        }
    }

    pub(super) fn creation_overrides(&self) -> SessionOverrides {
        self.catalog
            .launch
            .creation_overrides(self.nav.launch_workspace.as_deref())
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
        app.catalog.selected_agent = Some(fixture.target.agent_id.clone());
        assert_eq!(app.model_id(), None);
        assert_eq!(app.reasoning(), None);
        assert!(app.reasoning_levels().is_empty());
        app.catalog.launch.model = Some("fixture/explicit".parse().unwrap());
        app.catalog.launch.reasoning = Some(ReasoningPreference::Low);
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
        app.catalog.launch.model = Some("fixture/next-session".parse().unwrap());
        app.catalog.launch.reasoning = Some(ReasoningPreference::High);
        app.resident
            .insert(crate::app::Session::new(info, state, 1, client));
        app.resident.select(Some(1));
        assert_eq!(app.model_id(), Some(model.as_str()));
        assert_eq!(app.reasoning(), Some(reasoning));
        let description: ModelDescription = serde_json::from_value(serde_json::json!({
            "model":model,"provider":"fixture","context_window":1000,
            "supported_reasoning":["low","high"],"supports_tools":true,
            "supports_web_search":true
        }))
        .unwrap();
        app.catalog.models = vec![description];
        assert_eq!(
            app.reasoning_levels(),
            [ReasoningPreference::Low, ReasoningPreference::High]
        );
        drop(app);
        fixture.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn switching_model_uses_target_default_reasoning_instead_of_inheriting_previous() {
        use minicore_host_core::ModelDescription;
        let fixture = NativeHost::new().await;
        let (tx, _) = tokio::sync::mpsc::channel(crate::app::tasks::MESSAGE_CAPACITY);
        let mut app = App::new(fixture.client.clone(), tx, std::path::PathBuf::from("."));
        app.catalog.models = vec![
            ModelDescription {
                model: "p/alpha".parse().unwrap(),
                provider: "p".into(),
                context_window: 128_000,
                supported_reasoning: vec![
                    ReasoningPreference::Auto,
                    ReasoningPreference::High,
                    ReasoningPreference::Max,
                ],
                default_reasoning: Some(ReasoningPreference::High),
                supports_tools: true,
                supports_web_search: true,
                web_search: None,
            },
            ModelDescription {
                model: "p/beta".parse().unwrap(),
                provider: "p".into(),
                context_window: 128_000,
                supported_reasoning: vec![
                    ReasoningPreference::Auto,
                    ReasoningPreference::Low,
                    ReasoningPreference::Medium,
                    ReasoningPreference::High,
                ],
                default_reasoning: Some(ReasoningPreference::Medium),
                supports_tools: true,
                supports_web_search: true,
                web_search: None,
            },
            ModelDescription {
                model: "p/gamma".parse().unwrap(),
                provider: "p".into(),
                context_window: 64_000,
                supported_reasoning: vec![ReasoningPreference::Low, ReasoningPreference::High],
                default_reasoning: None,
                supports_tools: true,
                supports_web_search: false,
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

    #[tokio::test]
    async fn agy_agent_only_selects_agy_models_while_native_sees_all() {
        use minicore_host_core::{
            AgentSummary, ModelDescription, ProviderApi, ProviderDescription,
        };
        let fixture = NativeHost::new().await;
        let (tx, _) = tokio::sync::mpsc::channel(crate::app::tasks::MESSAGE_CAPACITY);
        let mut app = App::new(fixture.client.clone(), tx, std::path::PathBuf::from("."));
        app.catalog.providers = vec![
            ProviderDescription {
                name: "openai".into(),
                api: ProviderApi::Responses,
                stream: None,
                request_timeout_ms: None,
                default_network: minicore_host_core::DIRECT_NETWORK.into(),
                active_network: minicore_host_core::DIRECT_NETWORK.into(),
                custom_header_count: 0,
            },
            ProviderDescription {
                name: "agy".into(),
                api: ProviderApi::External("agy".parse().unwrap()),
                stream: None,
                request_timeout_ms: None,
                default_network: minicore_host_core::DIRECT_NETWORK.into(),
                active_network: minicore_host_core::DIRECT_NETWORK.into(),
                custom_header_count: 0,
            },
        ];
        app.catalog.models = vec![
            ModelDescription {
                model: "openai/gpt-6".parse().unwrap(),
                provider: "openai".into(),
                context_window: 200_000,
                supported_reasoning: vec![ReasoningPreference::Auto],
                default_reasoning: None,
                supports_tools: true,
                supports_web_search: true,
                web_search: None,
            },
            ModelDescription {
                model: "agy/gemini-4-hydrogen".parse().unwrap(),
                provider: "agy".into(),
                context_window: 1_000_000,
                supported_reasoning: vec![ReasoningPreference::Auto],
                default_reasoning: None,
                supports_tools: true,
                supports_web_search: false,
                web_search: None,
            },
        ];

        // Native agents exclude models backed by external agents (`agy`, etc.).
        let native_models = app.selectable_models();
        assert_eq!(native_models.len(), 1);
        assert_eq!(native_models[0].model.as_str(), "openai/gpt-6");

        // AGY agent only sees models backed by an `api: agy` provider.
        let agy_id = AgentId::new().unwrap();
        app.catalog.agents = vec![AgentSummary {
            id: agy_id.clone(),
            host_id: HostId::new().unwrap(),
            name: "agy".into(),
            source: AgentSource::External("agy".parse().unwrap()),
            role: String::new(),
            mode: StorageMode::Memory,
            lifecycle: AgentLifecycle::Active,
            config_revision: ConfigRevision::default(),
            default_session_id: None,
            deletion: None,
            sessions: Vec::new(),
        }];
        app.catalog.selected_agent = Some(agy_id);
        let filtered = app.selectable_models();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].model.as_str(), "agy/gemini-4-hydrogen");

        // Target-scoped helper lets Tasks filter a native child independently of an AGY parent.
        let child_models = app.selectable_models_for(&AgentSource::Native);
        assert_eq!(child_models.len(), 1);
        assert_eq!(child_models[0].model.as_str(), "openai/gpt-6");

        drop(app);
        fixture.finish().await;
    }

    #[tokio::test]
    async fn extension_capabilities_gate_quota_and_compaction_honestly() {
        use minicore_host_core::AgentSummary;

        let fixture = NativeHost::new().await;
        let (tx, _) = tokio::sync::mpsc::channel(crate::app::tasks::MESSAGE_CAPACITY);
        let mut app = App::new(fixture.client.clone(), tx, std::path::PathBuf::from("."));
        let custom_id: ExternalAgentId = "custom-ext".parse().unwrap();
        let custom_source = AgentSource::External(custom_id.clone());
        app.catalog.agents = vec![AgentSummary {
            id: AgentId::new().unwrap(),
            host_id: HostId::new().unwrap(),
            name: "custom".into(),
            source: custom_source.clone(),
            role: String::new(),
            mode: StorageMode::Memory,
            lifecycle: AgentLifecycle::Active,
            config_revision: ConfigRevision::default(),
            default_session_id: None,
            deletion: None,
            sessions: Vec::new(),
        }];

        // Ready snapshot declaring supports_quota=false skips quota scan.
        app.catalog.extensions = ExtensionsState::Ready(HostExtensionsSnapshot {
            packages: vec![],
            host_incarnation: fixture.client.initial_info().host_incarnation.clone(),
            config_revision: ConfigRevision::default(),
            external_agents: vec![ExternalAgentCapabilityDescription {
                id: custom_id.clone(),
                supports_quota: false,
                supports_compaction: false,
            }],
        });
        assert!(!app.has_quota_capable_external_agents());
        assert_eq!(
            app.external_agent_capability(&custom_source)
                .map(|c| c.supports_compaction),
            Some(false)
        );

        // Ready snapshot declaring supports_quota=true enables quota scan.
        app.catalog.extensions = ExtensionsState::Ready(HostExtensionsSnapshot {
            packages: vec![],
            host_incarnation: fixture.client.initial_info().host_incarnation.clone(),
            config_revision: ConfigRevision::default(),
            external_agents: vec![ExternalAgentCapabilityDescription {
                id: custom_id,
                supports_quota: true,
                supports_compaction: true,
            }],
        });
        assert!(app.has_quota_capable_external_agents());

        drop(app);
        fixture.finish().await;
    }
}
