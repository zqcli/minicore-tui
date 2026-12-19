use super::*;
use minicore_host_core::SessionOwnedWork;
use minicore_host_protocol::{
    AgentLifecycle, ConfigRevision, HostId, ReasoningPreference, Residency, Scheduling,
    SessionLifecycle, SessionRef, SessionStatus, StorageMode, Timestamp, WorkspaceRef,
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
            compaction: None,
            tool_cleanup: false,
            scope_cleanup: false,
            result_handoff: false,
        }),
        block_reason: None,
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
    let mut duplicate = agents[0].sessions[0].clone();
    duplicate.agent_id = other.clone();
    let ambiguous = [agents[0].clone(), agent(&other, None, vec![duplicate])];
    assert!(
        startup_session(&ambiguous, None, None, Some(&id), false, workspace)
            .unwrap_err()
            .contains("--agent-id")
    );
    assert_eq!(
        startup_session(&ambiguous, None, Some(&other), Some(&id), false, workspace)
            .unwrap()
            .unwrap()
            .agent_id,
        other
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
    let default_id = default.id.clone();
    let open = |sessions: &[SessionSummary], workspace: &Path| {
        let agents = [agent(
            &selected,
            Some(default_id.clone()),
            sessions.to_vec(),
        )];
        startup_session(&agents, Some(&selected), None, None, false, workspace)
            .unwrap()
            .map(|target| target.session_id)
    };
    // Same directory: the default opens as before.
    assert_eq!(
        open(std::slice::from_ref(&default), default_dir),
        Some(default_id.clone())
    );
    // Another directory: nothing opens, so the first input creates a Session there.
    assert_eq!(open(std::slice::from_ref(&default), here), None);
    // Ordinary startup does not guess another local session; use --continue for that.
    let local = session(&selected, here, 20);
    assert_eq!(open(&[default, local], here), None);
}

#[test]
fn recent_and_default_selection_skip_closed_and_delegated_sessions() {
    let selected = AgentId::new().unwrap();
    let workspace = Path::new("work");

    let open_root = session(&selected, workspace, 100);
    let mut closed = session(&selected, workspace, 500);
    closed.lifecycle = SessionLifecycle::Closed;
    let mut closing = session(&selected, workspace, 450);
    closing.lifecycle = SessionLifecycle::Closing;
    let mut delegated = session(&selected, workspace, 400);
    delegated.delegated_by = Some(SessionRef {
        agent_id: selected.clone(),
        session_id: open_root.id.clone(),
    });

    assert_eq!(
        pick_recent(
            &[
                closed.clone(),
                closing.clone(),
                delegated.clone(),
                open_root.clone(),
            ],
            Some(&selected),
            workspace,
        )
        .map(|s| &s.id),
        Some(&open_root.id)
    );
    assert!(
        pick_recent(
            &[closed.clone(), closing, delegated.clone()],
            None,
            workspace
        )
        .is_none()
    );

    // `--continue` skips closed and delegated sessions across agents.
    let agents_for_continue = [agent(
        &selected,
        None,
        vec![closed.clone(), delegated.clone(), open_root.clone()],
    )];
    assert_eq!(
        startup_session(&agents_for_continue, None, None, None, true, workspace)
            .unwrap()
            .map(|target| target.session_id),
        Some(open_root.id.clone())
    );

    // Closed or delegated default sessions are skipped without guessing another session.
    for default_id in [&closed.id, &delegated.id] {
        let agents = [agent(
            &selected,
            Some(default_id.clone()),
            vec![closed.clone(), delegated.clone(), open_root.clone()],
        )];
        assert_eq!(
            startup_session(&agents, Some(&selected), None, None, false, workspace).unwrap(),
            None
        );

        let no_open_agents = [agent(
            &selected,
            Some(default_id.clone()),
            vec![closed.clone(), delegated.clone()],
        )];
        assert_eq!(
            startup_session(
                &no_open_agents,
                Some(&selected),
                None,
                None,
                false,
                workspace
            )
            .unwrap(),
            None
        );
    }
}
