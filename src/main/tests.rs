use super::*;
use minicore_host_core::SessionOwnedWork;
use minicore_host_protocol::{
    ConfigRevision, ReasoningPreference, Residency, Scheduling, SessionLifecycle, SessionOrigin,
    SessionRef, SessionStatus, StorageMode, Timestamp, WorkspaceRef,
};

fn session(agent_id: &AgentId, workspace: &Path, activity: i64) -> SessionSummary {
    SessionSummary {
        origin: SessionOrigin::User {},
        binding_revision: Default::default(),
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
    let id = SessionId::new().unwrap();
    let target = checked_session(id.clone(), owner.clone(), None).unwrap();
    assert_eq!(target.agent_id, owner);
    assert_eq!(target.session_id, id);
    assert_eq!(
        checked_session(id.clone(), owner.clone(), Some(&owner)).unwrap(),
        target
    );
    let error = checked_session(id.clone(), owner.clone(), Some(&other)).unwrap_err();
    assert!(error.contains(&format!("--session {id}")));
    assert!(error.contains(owner.as_str()));
    assert!(error.contains(&format!("--agent-id {other}")));
}

#[test]
fn recent_selection_skips_closed_and_delegated_sessions() {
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

    let mut automation = session(&selected, workspace, 300);
    automation.origin = SessionOrigin::Automation {
        automation_id: "scheduler".parse().unwrap(),
    };
    let mut orphan = session(&selected, workspace, 200);
    orphan.origin = SessionOrigin::Agent {};
    let skipped = [closed, closing, delegated, automation, orphan];
    assert!(pick_recent(&skipped, None, workspace).is_none());
    assert_eq!(
        pick_recent(
            skipped.iter().chain([&open_root]),
            Some(&selected),
            workspace,
        )
        .map(|s| &s.id),
        Some(&open_root.id)
    );
}
