use super::*;
use minicore_host_core::SessionOwnedWork;
use minicore_host_protocol::{
    AgentLifecycle, ConfigRevision, HostId, ReasoningPreference, Residency, Scheduling,
    SessionLifecycle, SessionStatus, StorageMode, Timestamp, WorkspaceRef,
};

fn session(agent_id: &AgentId, workspace: &Path, activity: i64) -> SessionSummary {
    SessionSummary {
        created_at: Timestamp::from_unix_milliseconds(0).unwrap(),
        last_activity_at: Timestamp::from_unix_milliseconds(activity).unwrap(),
        workspace: Some(WorkspaceRef {
            path: workspace.to_string_lossy().into(),
        }),
        model: "fixture/model".parse().unwrap(),
        reasoning: ReasoningPreference::Auto,
        id: SessionId::new().unwrap(),
        agent_id: agent_id.clone(),
        role: "assistant".into(),
        title: None,
        first_user_preview: None,
        mode: StorageMode::Persistent,
        config_revision: ConfigRevision::default(),
        status: SessionStatus::Idle,
        last_outcome: None,
        lifecycle: SessionLifecycle::Open,
        scheduling: Scheduling::Auto,
        pause_reasons: Vec::new(),
        residency: Residency::Unloaded,
        active_turn_id: None,
        next_step: 0,
        next_turn: 0,
        agent_next_step: 0,
        agent_next_turn: 0,
        pending_interactions: 0,
        owned_work: Box::new(SessionOwnedWork {
            model: false,
            tools: Vec::new(),
            preparing: false,
            history_save: false,
            metadata_save: false,
            compaction: None,
            tool_cleanup: false,
            scope_cleanup: false,
            result_handoff: false,
        }),
        block_reason: None,
        metadata_fault: None,
        deletion: None,
        end_reason: None,
        forked_from: None,
        tree_parent: None,
        delegated_by: None,
        delegation_root: None,
    }
}

fn agent(
    id: &AgentId,
    default_session_id: Option<SessionId>,
    sessions: Vec<SessionSummary>,
) -> AgentSummary {
    AgentSummary {
        id: id.clone(),
        host_id: HostId::new().unwrap(),
        name: "Fixture".into(),
        source: minicore_host_protocol::AgentSource::Native,
        role: "assistant".into(),
        mode: StorageMode::Persistent,
        lifecycle: AgentLifecycle::Active,
        config_revision: ConfigRevision::default(),
        default_session_id,
        metadata_saving: false,
        metadata_fault: None,
        deletion: None,
        sessions,
    }
}

#[test]
fn continue_uses_actual_activity_within_the_selected_agent_and_workspace() {
    let selected = AgentId::new().unwrap();
    let other = AgentId::new().unwrap();
    let workspace = Path::new("work");
    let sessions = vec![
        session(&selected, workspace, 200),
        session(&selected, workspace, 100),
        session(&other, workspace, 400),
        session(&selected, Path::new("elsewhere"), 500),
    ];
    assert_eq!(
        pick_recent(&sessions, Some(&selected), workspace)
            .unwrap()
            .id,
        sessions[0].id
    );
}

#[test]
fn explicit_session_keeps_its_real_owner_and_rejects_a_conflicting_agent() {
    let owner = AgentId::new().unwrap();
    let other = AgentId::new().unwrap();
    let workspace = Path::new("work");
    let session = session(&owner, workspace, 10);
    let id = session.id.clone();
    let agents = [agent(&owner, None, vec![session])];
    let result = startup_session(&agents, Some(&other), None, Some(&id), false, workspace)
        .unwrap()
        .unwrap();
    assert_eq!(result.agent_id, owner);
    assert!(
        startup_session(
            &agents,
            Some(&other),
            Some(&other),
            Some(&id),
            false,
            workspace
        )
        .is_err()
    );
}

#[test]
fn missing_saved_default_is_visible_and_never_replaced_with_another_session() {
    let selected = AgentId::new().unwrap();
    let workspace = Path::new("work");
    let sessions = vec![session(&selected, workspace, 10)];
    let agents = [agent(
        &selected,
        Some(SessionId::new().unwrap()),
        sessions.clone(),
    )];
    assert!(startup_session(&agents, Some(&selected), None, None, false, workspace).is_err());
    let agents = [agent(
        &selected,
        Some(sessions[0].id.clone()),
        sessions.clone(),
    )];
    assert_eq!(
        startup_session(&agents, Some(&selected), None, None, false, workspace)
            .unwrap()
            .unwrap()
            .session_id,
        sessions[0].id
    );
}

#[test]
fn starting_in_another_workspace_never_opens_the_default_sessions_project() {
    let selected = AgentId::new().unwrap();
    let default_dir = Path::new("project-a");
    let here = Path::new("project-b");
    let default = session(&selected, default_dir, 50);
    let open = |sessions: &[SessionSummary], workspace: &Path| {
        let agents = [agent(
            &selected,
            Some(default.id.clone()),
            sessions.to_vec(),
        )];
        startup_session(&agents, Some(&selected), None, None, false, workspace)
            .unwrap()
            .map(|target| target.session_id)
    };
    // Same directory: the default opens as before.
    assert_eq!(
        open(std::slice::from_ref(&default), default_dir),
        Some(default.id.clone())
    );
    // Another directory: nothing opens, so the first input creates a Session there.
    assert_eq!(open(std::slice::from_ref(&default), here), None);
    // Unless that directory already has recent work, which resumes instead.
    let local = session(&selected, here, 20);
    assert_eq!(
        open(&[default.clone(), local.clone()], here),
        Some(local.id)
    );
}
