use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host::HostClient;
use minicore_host_core::{Host, HostSettings, ResourceFuture, ResourceResolver};
use minicore_host_protocol::{
    AgentConfig, AgentCreate, AgentId, Fault, FaultKind, HostLifecycle, HostShutdownRequest,
    HostShutdownStrategy, NullablePatch, ReasoningPreference, Scheduling, SessionConfig,
    SessionConfigPatch, SessionLifecycle, SessionOverrides, SessionRef, SessionUpdateChanges,
    StorageMode, WebSearchMode, WorkspaceRef,
};
use tokio::sync::mpsc;

use super::harness::Harness;
use crate::app::{
    Action, App, LaunchSettings, Msg, NOTICE_TTL, NoticeLevel, Overlay, SessionOp, commands, tasks,
};
use crate::testing::real_bounded;

async fn picker_loaded(h: &mut Harness) {
    h.until(|app| matches!(&app.overlay, Overlay::Workspace(picker) if picker.pending.is_none()))
        .await;
}

async fn take_msg(h: &mut Harness, matches: impl Fn(&Msg) -> bool) -> Msg {
    take_app_msg(&mut h.app, &mut h.messages, matches).await
}

async fn take_app_msg(
    app: &mut App,
    messages: &mut mpsc::Receiver<Msg>,
    matches: impl Fn(&Msg) -> bool,
) -> Msg {
    real_bounded(async {
        loop {
            let msg = messages.recv().await.expect("App message stream ended");
            if matches(&msg) {
                return msg;
            }
            app.on_msg(msg);
            assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
        }
    })
    .await
}

async fn take_workspace_validated(h: &mut Harness) -> Msg {
    take_msg(h, |msg| matches!(msg, Msg::WorkspaceValidated { .. })).await
}

async fn take_workspace_updated(h: &mut Harness) -> Msg {
    take_msg(h, |msg| matches!(msg, Msg::SessionWorkspaceUpdated { .. })).await
}

async fn confirm_workspace_update(h: &mut Harness) {
    let updated = take_workspace_updated(h).await;
    let Msg::SessionWorkspaceUpdated { result, .. } = &updated else {
        unreachable!();
    };
    result.as_ref().unwrap();
    h.app.on_msg(updated);
}

fn assert_no_task_spawned(h: &mut Harness, reduce: impl FnOnce(&mut crate::app::App)) {
    // These tests use a current-thread runtime. No task is polled between the two counts.
    let metrics = tokio::runtime::Handle::current().metrics();
    let before = metrics.num_alive_tasks();
    reduce(&mut h.app);
    assert_eq!(metrics.num_alive_tasks(), before);
}

fn set_workspace(h: &mut Harness, path: &Path) {
    h.app
        .on_action(Action::SetWorkspace(path.to_string_lossy().into_owned()));
}

async fn session_in(h: &Harness, path: &Path) -> SessionRef {
    tasks::create_session(
        &h.native.client,
        h.native.target.agent_id.clone(),
        SessionOverrides(SessionConfigPatch {
            workspace: NullablePatch::Set(WorkspaceRef {
                path: path.to_string_lossy().into_owned(),
            }),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .session
}

#[tokio::test]
async fn workspace_command_updates_open_session_and_launch_workspace_and_clear_detaches() {
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("other-repo");
    std::fs::create_dir(&other).unwrap();
    let other_canonical = other.canonicalize().unwrap();

    let mut h = Harness::opened().await;
    // Keep the same first block cached while the workspace changes twice.
    h.app
        .resident
        .current_mut()
        .unwrap()
        .transcript
        .push(crate::transcript::Block::User {
            text: "Check workspace".into(),
            kind: crate::transcript::UserKind::Prompt,
            at: None,
            expanded: None,
        });
    let banner = |h: &mut Harness| {
        h.render_text(80, 24)
            .lines()
            .nth(2)
            .unwrap()
            .trim()
            .to_owned()
    };
    assert_eq!(banner(&mut h), "██ ▀▀ ██  No workspace");
    h.app.feedback.flash = None;
    set_workspace(&mut h, &other);
    let validated = take_workspace_validated(&mut h).await;
    h.app.on_msg(validated);
    assert!(h.app.feedback.flash.is_none());
    confirm_workspace_update(&mut h).await;
    h.until(|app| {
        app.resident
            .current()
            .and_then(|s| s.info.config.workspace.as_ref())
            .is_some_and(|ws| {
                Path::new(&ws.path).canonicalize().ok().as_ref() == Some(&other_canonical)
            })
    })
    .await;
    assert_eq!(
        h.app.nav.launch_workspace.as_deref(),
        Some(other_canonical.as_path())
    );

    // `/workspace clear` clears both the current Session and launch_workspace.
    assert!(banner(&mut h).ends_with("other-repo"));
    h.app.feedback.flash = None;
    h.app.on_action(Action::ClearWorkspace);
    assert!(h.app.feedback.flash.is_none());
    confirm_workspace_update(&mut h).await;
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.info.config.workspace.is_none())
    })
    .await;
    assert!(h.app.nav.launch_workspace.is_none());
    assert_eq!(banner(&mut h), "██ ▀▀ ██  No workspace");
    h.finish().await;
}

#[tokio::test]
async fn clear_sets_the_plain_new_default_before_the_origin_write_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let original_path = dir.path().canonicalize().unwrap();
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    let origin = h.native.client.session(&original.session_id);
    set_workspace(&mut h, &original_path);
    confirm_workspace_update(&mut h).await;
    assert_eq!(
        h.app.nav.launch_workspace.as_deref(),
        Some(original_path.as_path())
    );

    let requests = h.app.nav.workspace_requests.clone();
    let writes = requests.write.lock().await;
    h.app.feedback.flash = None;
    h.app.on_action(Action::ClearWorkspace);
    assert!(h.app.nav.launch_workspace.is_none());
    assert!(h.app.feedback.flash.is_none());
    h.app.on_action(Action::NewSession);
    h.until(|app| app.current_ref().is_some_and(|target| target != original))
        .await;
    let new = h.app.current_ref().unwrap();
    assert_eq!(new.agent_id, original.agent_id);
    assert!(h.app.active_workspace_path().is_none());
    let created = h.native.client.session(&new.session_id);
    let new_info = created.info(tasks::options()).await.unwrap();
    assert!(new_info.config.workspace.is_none());
    let before_clear = origin.info(tasks::options()).await.unwrap();
    assert_eq!(
        Path::new(&before_clear.config.workspace.unwrap().path),
        original_path.as_path()
    );
    assert!(h.app.feedback.flash.is_none());

    drop(writes);
    confirm_workspace_update(&mut h).await;
    let after_clear = origin.info(tasks::options()).await.unwrap();
    assert!(after_clear.config.workspace.is_none());
    assert!(h.app.nav.launch_workspace.is_none());
    assert_eq!(h.app.current_ref(), Some(new));
    let (flash, _) = h.app.feedback.flash.as_ref().unwrap();
    assert!(flash.starts_with("Workspace cleared for "));
    h.finish().await;
}

#[tokio::test]
async fn failed_host_workspace_roots_does_not_browse_or_create_locally() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("local-only")).unwrap();
    let native = crate::testing::NativeHost::new().await;
    let disconnected = HostClient::in_process(native.client.host().unwrap()).unwrap();
    disconnected.close();
    let error = disconnected
        .workspace_roots(tasks::options())
        .await
        .unwrap_err();
    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(disconnected, tx, dir.path().to_path_buf());

    app.open_workspace_picker();
    let listed = take_app_msg(&mut app, &mut messages, |msg| {
        matches!(msg, Msg::WorkspaceListed { .. })
    })
    .await;
    app.on_msg(listed);
    let Overlay::Workspace(picker) = &app.overlay else {
        panic!("workspace picker closed on a read failure");
    };
    assert_eq!(picker.error, Some(crate::fault::call_error(&error)));
    assert!(picker.entries.is_empty());

    app.on_workspace_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    app.edit_workspace_filter("must-not-create");
    app.on_workspace_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(&app.overlay, Overlay::Workspace(picker)
        if picker.pending.is_none() && picker.error.is_some()));
    assert!(!dir.path().join("must-not-create").exists());
    native.finish().await;
}

#[tokio::test]
async fn clicking_footer_workspace_reports_empty_roots_and_allows_manual_path() {
    let dir = tempfile::tempdir().unwrap();
    let repo_a = dir.path().join("repo-a");
    let repo_b = dir.path().join("repo-b");
    std::fs::create_dir(&repo_a).unwrap();
    std::fs::create_dir(&repo_b).unwrap();
    let repo_a_canon = repo_a.canonicalize().unwrap();
    let repo_b_canon = repo_b.canonicalize().unwrap();

    let mut h = Harness::opened().await;
    set_workspace(&mut h, &repo_a);
    confirm_workspace_update(&mut h).await;
    h.until(|app| {
        app.resident
            .current()
            .and_then(|s| s.info.config.workspace.as_ref())
            .is_some_and(|ws| {
                Path::new(&ws.path).canonicalize().ok().as_ref() == Some(&repo_a_canon)
            })
    })
    .await;

    // Render once so footer workspace hit rect is populated, then click it.
    let _ = h.render_text(100, 20);
    let hit = h.app.hits.workspace_hit;
    assert!(
        !hit.is_empty(),
        "footer workspace hit area must be recorded"
    );
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit.x + 1,
        row: hit.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(matches!(h.app.overlay, Overlay::Workspace(_)));
    picker_loaded(&mut h).await;

    let Overlay::Workspace(picker) = &h.app.overlay else {
        panic!("workspace picker should stay open");
    };
    assert_eq!(picker.roots.as_deref(), Some(&[][..]));
    assert!(picker.entries.is_empty());
    assert!(
        picker
            .error
            .as_deref()
            .is_some_and(|error| error.contains("workspace_roots")),
        "unexpected error: {:?}",
        picker.error
    );

    // Ctrl+N refuses to bypass Host with a local mkdir when workspace_roots is empty.
    h.ctrl(KeyCode::Char('n'));
    h.type_text("repo-c");
    h.press(KeyCode::Enter);
    picker_loaded(&mut h).await;
    assert!(!dir.path().join("repo-c").exists());
    assert!(matches!(
        &h.app.overlay,
        Overlay::Workspace(picker)
            if picker.error.as_deref().is_some_and(|error| error.contains("workspace_roots"))
    ));

    // Dismiss folder-creation prompt, then enter a path directly.
    h.press(KeyCode::Esc);
    h.type_text(&repo_b.to_string_lossy());
    h.press(KeyCode::Enter);
    confirm_workspace_update(&mut h).await;
    h.until(|app| {
        app.resident
            .current()
            .and_then(|s| s.info.config.workspace.as_ref())
            .is_some_and(|ws| {
                Path::new(&ws.path).canonicalize().ok().as_ref() == Some(&repo_b_canon)
            })
    })
    .await;
    assert!(h.app.overlay.is_none());
    h.finish().await;
}

#[tokio::test]
async fn blank_enter_does_not_auto_resume_paused_session_and_draft_pause_reports_usage() {
    let mut h = Harness::opened().await;
    h.app.on_action(Action::Pause);
    let paused = take_msg(&mut h, |msg| {
        let Msg::Session(_, op) = msg else {
            return false;
        };
        matches!(op.as_ref(), SessionOp::Mutation { label, .. } if label == "pause")
    })
    .await;
    h.app.on_msg(paused);
    assert!(
        h.app.feedback.flash.is_some(),
        "pause should flash feedback"
    );
    h.until(|app| app.resident.current().is_some_and(|s| s.paused()))
        .await;

    // Blank Enter cannot issue a resume RPC, even if it has not been polled yet.
    assert_no_task_spawned(&mut h, |app| {
        app.on_action(Action::Submit { follow: false })
    });
    let state = h
        .native
        .client
        .session(&h.native.target.session_id)
        .state(tasks::options())
        .await
        .unwrap();
    assert_eq!(state.data.scheduling, Scheduling::Paused);

    // Explicit `/continue` (`Action::Resume`) resumes and flashes feedback.
    h.app.on_action(Action::Resume);
    h.until(|app| app.resident.current().is_some_and(|s| !s.paused()))
        .await;

    // On a draft screen with no active session, `/pause` reports a usage notice.
    h.app.select_session(None);
    h.app.feedback.notices.clear();
    h.app.on_action(Action::Pause);
    assert!(
        h.app
            .feedback
            .notices
            .back()
            .is_some_and(|n| n.level == NoticeLevel::Usage && n.text.contains("No active session")),
        "pausing with no active session should show a usage notice: {:?}",
        h.app.feedback.notices
    );
    h.finish().await;
}

#[tokio::test]
async fn workspace_validation_after_session_switch_updates_origin_session_only() {
    let dir = tempfile::tempdir().unwrap();
    let repo_a_next = dir.path().join("repo-a-next");
    let repo_b = dir.path().join("repo-b");
    std::fs::create_dir(&repo_a_next).unwrap();
    std::fs::create_dir(&repo_b).unwrap();
    let repo_a_next_canon = repo_a_next.canonicalize().unwrap();
    let repo_b_canon = repo_b.canonicalize().unwrap();

    let mut h = Harness::opened().await;
    let session_a = h.native.target.clone();
    let session_b = session_in(&h, &repo_b_canon).await;

    // Hold A's validation while B becomes current.
    set_workspace(&mut h, &repo_a_next);
    let validated = take_workspace_validated(&mut h).await;

    h.open(&session_b).await;
    let launch = h.app.nav.launch_workspace.clone();

    h.app.on_msg(validated);
    confirm_workspace_update(&mut h).await;
    h.until(|app| {
        app.resident
            .find(&session_a)
            .and_then(|s| s.info.config.workspace.as_ref())
            .is_some_and(|ws| Path::new(&ws.path) == repo_a_next_canon.as_path())
    })
    .await;

    let host_a = h
        .native
        .client
        .session(session_a.session_id)
        .info(tasks::options())
        .await
        .unwrap();
    let host_b = h
        .native
        .client
        .session(&session_b.session_id)
        .info(tasks::options())
        .await
        .unwrap();
    assert_eq!(
        Path::new(&host_a.config.workspace.unwrap().path),
        repo_a_next_canon.as_path()
    );
    assert_eq!(
        Path::new(&host_b.config.workspace.unwrap().path),
        repo_b_canon.as_path()
    );
    assert_eq!(h.app.current_ref(), Some(session_b));
    assert_eq!(
        h.app.active_workspace_path().map(Path::new),
        Some(repo_b_canon.as_path())
    );
    assert_eq!(h.app.nav.workspace, repo_b_canon);
    assert_eq!(h.app.nav.launch_workspace, launch);
    h.finish().await;
}

#[tokio::test]
async fn evicted_or_reopened_origin_uses_current_host_revision() {
    let dir = tempfile::tempdir().unwrap();
    let change = dir.path().canonicalize().unwrap();
    for reopen in [false, true] {
        let mut h = Harness::opened().await;
        let target = h.native.target.clone();
        let origin = h.native.client.session(&target.session_id);
        let session_b = h.another_session().await;
        let original_epoch = h.app.resident.current().unwrap().epoch;
        set_workspace(&mut h, &change);
        let validated = take_workspace_validated(&mut h).await;
        h.open(&session_b).await;
        h.app.resident.evict_idle_except(&[&session_b], 1);
        assert!(h.app.resident.find(&target).is_none());
        if reopen {
            h.open(&target).await;
            assert_ne!(h.app.resident.current().unwrap().epoch, original_epoch);
        }

        // Advance the Host revision without reducing any TUI observations of it.
        let revision = origin.info(tasks::options()).await.unwrap().config_revision;
        tasks::update(
            &origin,
            minicore_host_protocol::BindingExpectation::Current {},
            revision,
            SessionUpdateChanges {
                title: NullablePatch::Set("Host-side rename".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        h.app.on_msg(validated);
        confirm_workspace_update(&mut h).await;
        let info = origin.info(tasks::options()).await.unwrap();
        assert_eq!(info.config_revision, revision + 2);
        assert_eq!(info.title.as_deref(), Some("Host-side rename"));
        assert_eq!(
            Path::new(&info.config.workspace.unwrap().path),
            change.as_path()
        );
        assert!(
            h.app
                .feedback
                .flash
                .as_ref()
                .is_some_and(|(text, _)| { text.starts_with("Workspace set to ") })
        );
        if reopen {
            h.until(|app| app.nav.workspace == change).await;
        } else {
            assert_eq!(h.app.current_ref(), Some(session_b));
            h.until(|app| {
                app.catalog
                    .session_summary(&target)
                    .and_then(|session| session.workspace.as_ref())
                    .is_some_and(|ws| Path::new(&ws.path) == change.as_path())
            })
            .await;
        }
        h.finish().await;
    }
}

#[tokio::test]
async fn draft_workspace_validation_after_opening_session_keeps_session_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let draft_dir = dir.path().join("draft-repo");
    let repo_b = dir.path().join("session-b-repo");
    std::fs::create_dir(&draft_dir).unwrap();
    std::fs::create_dir(&repo_b).unwrap();
    let draft_dir_canon = draft_dir.canonicalize().unwrap();
    let repo_b_canon = repo_b.canonicalize().unwrap();

    let mut h = Harness::opened().await;
    let session_b = session_in(&h, &repo_b_canon).await;

    h.app.select_session(None);
    set_workspace(&mut h, &draft_dir);
    let validated = take_workspace_validated(&mut h).await;

    // Open session B before the draft validation completes.
    h.open(&session_b).await;

    assert_no_task_spawned(&mut h, |app| {
        app.on_msg(validated);
    });
    let host_b = h
        .native
        .client
        .session(session_b.session_id)
        .info(tasks::options())
        .await
        .unwrap();

    assert_eq!(
        h.app.nav.launch_workspace.as_deref(),
        Some(draft_dir_canon.as_path())
    );
    assert_eq!(h.app.nav.workspace, repo_b_canon);
    assert_eq!(
        Path::new(&host_b.config.workspace.unwrap().path),
        repo_b_canon.as_path()
    );

    // While a workspace-less Session is opening the navigation base must stay put as well.
    let target = h.another_session().await;
    h.app.select_session(None);
    set_workspace(&mut h, dir.path());
    let validated = take_workspace_validated(&mut h).await;
    h.app.open_session(target.clone());
    assert!(h.app.nav.loading_session);
    assert_no_task_spawned(&mut h, |app| {
        app.on_msg(validated);
    });
    h.until(|app| app.current_ref().as_ref() == Some(&target))
        .await;
    assert!(h.app.active_workspace_path().is_none());
    assert_eq!(h.app.nav.workspace, repo_b_canon);
    assert_eq!(
        h.app.nav.launch_workspace,
        Some(dir.path().canonicalize().unwrap())
    );
    h.finish().await;
}

#[tokio::test]
async fn clear_workspace_invalidates_pending_validation_and_old_commit_feedback() {
    let dir = tempfile::tempdir().unwrap();
    let slow_dir = dir.path().join("slow-repo");
    std::fs::create_dir(&slow_dir).unwrap();

    let mut h = Harness::opened().await;
    let origin = h.native.client.session(&h.native.target.session_id);
    set_workspace(&mut h, dir.path());
    let already_committed = take_workspace_updated(&mut h).await;
    assert!(matches!(
        already_committed,
        Msg::SessionWorkspaceUpdated { result: Ok(_), .. }
    ));

    // Hold validation's reply until the clear commits.
    set_workspace(&mut h, &slow_dir);
    let slow_validated = take_workspace_validated(&mut h).await;

    h.app.on_action(Action::ClearWorkspace);
    confirm_workspace_update(&mut h).await;
    h.app.feedback.flash = None;

    // A stale validation must not enqueue even an unpolled write.
    assert_no_task_spawned(&mut h, |app| {
        app.on_msg(slow_validated);
    });
    h.app.on_msg(already_committed);
    let host_info = origin.info(tasks::options()).await.unwrap();
    assert!(h.app.nav.launch_workspace.is_none());
    assert!(host_info.config.workspace.is_none());
    assert!(h.app.feedback.flash.is_none());
    h.finish().await;
}

#[tokio::test]
async fn newer_workspace_request_supersedes_an_older_success_or_failure() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    std::fs::create_dir(&old).unwrap();
    let newest = dir.path().canonicalize().unwrap();
    let mut h = Harness::opened().await;

    h.app.on_action(Action::ClearWorkspace);
    let old_clear = take_workspace_updated(&mut h).await;
    assert!(matches!(
        old_clear,
        Msg::SessionWorkspaceUpdated { result: Ok(_), .. }
    ));
    set_workspace(&mut h, &old);
    let old_success = take_workspace_validated(&mut h).await;
    set_workspace(&mut h, &dir.path().join("missing"));
    let old_failure = take_workspace_validated(&mut h).await;
    set_workspace(&mut h, &newest);
    let latest = take_workspace_validated(&mut h).await;

    h.app.feedback.notices.clear();
    assert_no_task_spawned(&mut h, |app| {
        app.on_msg(old_success);
        app.on_msg(old_failure);
    });
    assert!(h.notices().is_empty());
    h.app.on_msg(latest);
    confirm_workspace_update(&mut h).await;
    let flash = h.app.feedback.flash.clone();
    h.app.on_msg(old_clear);
    assert_eq!(h.app.feedback.flash, flash);
    assert_eq!(
        h.app.nav.launch_workspace.as_deref(),
        Some(newest.as_path())
    );
    h.finish().await;
}

#[tokio::test]
async fn clear_supersedes_a_workspace_write_queued_before_host_admission() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::opened().await;
    let origin = h.native.client.session(&h.native.target.session_id);
    let before = origin.info(tasks::options()).await.unwrap().config_revision;
    let requests = h.app.nav.workspace_requests.clone();
    let writes = requests.write.lock().await;
    set_workspace(&mut h, dir.path());
    let validated = take_workspace_validated(&mut h).await;
    h.app.on_msg(validated);
    h.app.on_action(Action::ClearWorkspace);
    drop(writes);

    confirm_workspace_update(&mut h).await;
    let info = origin.info(tasks::options()).await.unwrap();
    assert_eq!(info.config_revision, before + 1);
    assert!(info.config.workspace.is_none());
    assert!(h.app.nav.launch_workspace.is_none());
    assert_eq!(
        h.app.feedback.flash.as_ref().unwrap().0,
        "Workspace cleared"
    );
    h.finish().await;
}

#[tokio::test]
async fn workspace_reply_cannot_close_or_write_errors_into_a_replacement_picker() {
    let dir = tempfile::tempdir().unwrap();
    let valid = dir.path().canonicalize().unwrap();
    let mut h = Harness::opened().await;

    let missing = valid.join("missing");
    for (path, exists) in [(&valid, true), (&missing, false)] {
        h.app.open_workspace_picker();
        picker_loaded(&mut h).await;
        let Overlay::Workspace(original) = &h.app.overlay else {
            unreachable!();
        };
        let original = original.id;
        set_workspace(&mut h, path);
        let validated = take_workspace_validated(&mut h).await;
        h.press(KeyCode::Esc);
        h.app.open_workspace_picker();
        picker_loaded(&mut h).await;

        h.app.on_msg(validated);
        if exists {
            confirm_workspace_update(&mut h).await;
        }
        let Overlay::Workspace(replacement) = &h.app.overlay else {
            panic!("workspace reply closed the replacement picker");
        };
        assert_ne!(replacement.id, original);
        assert!(
            replacement
                .error
                .as_deref()
                .is_some_and(|error| error.contains("workspace_roots")),
            "unexpected error: {:?}",
            replacement.error
        );
        assert!(replacement.pending.is_none());
        if !exists {
            assert!(
                h.notices()
                    .iter()
                    .any(|n| n.contains("Workspace not found"))
            );
        }
    }
    set_workspace(&mut h, &missing);
    let rejected = take_workspace_validated(&mut h).await;
    h.app.on_msg(rejected);
    assert!(matches!(&h.app.overlay, Overlay::Workspace(picker)
        if picker.pending.is_none() && picker.error.is_some()));
    h.finish().await;
}

struct MetadataOnlyResources;

impl ResourceResolver for MetadataOnlyResources {
    fn validate(&self, _: &SessionConfig) -> Result<(), Fault> {
        Ok(())
    }

    fn resolve<'a>(&'a self, _: &'a SessionConfig) -> ResourceFuture<'a> {
        Box::pin(async {
            Err(Fault::new(
                FaultKind::SessionResourceMissing,
                "workspace lifecycle fixture does not execute turns",
            ))
        })
    }
}

#[tokio::test]
async fn closed_or_removed_origin_rejects_delayed_workspace_change() {
    let dir = tempfile::tempdir().unwrap();
    // Memory Sessions are reclaimed on close. A persisted Session remains readable
    // after close and can exercise the lifecycle fence independently of removal.
    let host = Host::open_persistent(
        dir.path(),
        HostSettings {
            name: "Workspace lifecycle fixture".into(),
        },
        Arc::new(MetadataOnlyResources),
    )
    .await
    .unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();
    let session_b = tasks::create_agent(
        &client,
        "Workspace lifecycle fixture".into(),
        AgentConfig::default(),
        SessionOverrides::default(),
    )
    .await
    .unwrap();
    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx, dir.path().to_path_buf());
    app.adopt(
        *tasks::open(
            client.clone(),
            session_b.clone(),
            LaunchSettings::default(),
            None,
        )
        .await
        .unwrap(),
    );

    for remove in [false, true] {
        let target = tasks::create_session(
            &client,
            session_b.agent_id.clone(),
            SessionOverrides::default(),
        )
        .await
        .unwrap()
        .session;
        let origin = client.session(&target.session_id);
        let before = origin.info(tasks::options()).await.unwrap();
        assert_eq!(before.mode, StorageMode::Persistent);
        app.adopt(
            *tasks::open(
                client.clone(),
                target.clone(),
                LaunchSettings::default(),
                None,
            )
            .await
            .unwrap(),
        );
        app.open_workspace_picker();
        let listed = take_app_msg(&mut app, &mut messages, |msg| {
            matches!(msg, Msg::WorkspaceListed { .. })
        })
        .await;
        app.on_msg(listed);
        app.on_action(Action::SetWorkspace(
            dir.path().to_string_lossy().into_owned(),
        ));
        let validated = take_app_msg(&mut app, &mut messages, |msg| {
            matches!(msg, Msg::WorkspaceValidated { .. })
        })
        .await;
        let Msg::WorkspaceValidated { result, .. } = &validated else {
            unreachable!();
        };
        result.as_ref().unwrap();
        app.open_session(session_b.clone());
        assert_eq!(app.current_ref().as_ref(), Some(&session_b));
        if remove {
            origin
                .delete(
                    minicore_host_protocol::BindingExpectation::Current {},
                    tasks::operation_id().unwrap(),
                    true,
                    tasks::options(),
                )
                .await
                .unwrap();
        } else {
            origin
                .close(
                    minicore_host_protocol::BindingExpectation::Current {},
                    tasks::operation_id().unwrap(),
                    tasks::options(),
                )
                .await
                .unwrap();
        }
        real_bounded(async {
            loop {
                let settled = if remove {
                    app.nav
                        .pending_states
                        .get(&target)
                        .and_then(|snapshot| snapshot.data.deletion.as_ref())
                        .is_some_and(|deletion| deletion.data.removed())
                } else {
                    app.resident
                        .find(&target)
                        .expect("closing a persistent Session keeps it readable")
                        .state
                        .data
                        .lifecycle
                        == SessionLifecycle::Closed
                };
                if settled {
                    break;
                }
                app.on_msg(messages.recv().await.expect("Host lifecycle observation"));
                assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
            }
        })
        .await;
        if remove {
            assert!(app.resident.find(&target).is_none());
        }

        let active = app.nav.workspace.clone();
        let launch = app.nav.launch_workspace.clone();
        app.feedback.flash = None;
        app.on_msg(validated);
        assert!(app.feedback.flash.is_none());
        let rejected = take_app_msg(&mut app, &mut messages, |msg| {
            matches!(msg, Msg::SessionWorkspaceUpdated { .. })
        })
        .await;
        assert!(matches!(
            &rejected,
            Msg::SessionWorkspaceUpdated { target: rejected, result: Err(_), .. } if rejected == &target
        ));
        app.on_msg(rejected);
        assert!(app.feedback.flash.is_none());
        assert!(
            app.feedback
                .last_error
                .as_ref()
                .unwrap()
                .contains(target.session_id.as_str())
        );
        assert_eq!(app.current_ref().as_ref(), Some(&session_b));
        assert_eq!(app.nav.workspace, active);
        assert_eq!(app.nav.launch_workspace, launch);
        if !remove {
            let after = origin.info(tasks::options()).await.unwrap();
            assert_eq!(after.config.workspace, before.config.workspace);
            assert_eq!(after.config_revision, before.config_revision);
        }
    }

    messages.close();
    app.host.local_files.finish().await;
    drop(app);
    let control = host.process_control();
    control
        .shutdown(HostShutdownRequest {
            operation_id: tasks::operation_id().unwrap(),
            strategy: HostShutdownStrategy::Graceful,
        })
        .unwrap();
    real_bounded(async {
        let mut state = control.snapshot().unwrap();
        while state.lifecycle != HostLifecycle::Stopped {
            state = control.changed(&state).await.unwrap();
        }
        assert!(state.shutdown_fault.is_none(), "{:?}", state.shutdown_fault);
    })
    .await;
    client.close();
}

#[tokio::test]
async fn new_with_path_uses_captured_settings_without_displacing_a_newer_plain_new() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    let mut config = AgentConfig::default();
    config.session_defaults.model = "fixture/gated".parse().unwrap();
    let other = h
        .native
        .client
        .create_agent(
            AgentCreate {
                operation_id: tasks::operation_id().unwrap(),
                name: "Other Agent".into(),
                mode: StorageMode::Memory,
                config,
                initial_message: None,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    let other_agent = other.agent_id.unwrap();
    let captured = LaunchSettings {
        model: Some("fixture/captured".parse().unwrap()),
        reasoning: Some(ReasoningPreference::Low),
        web_search: Some(WebSearchMode::Off),
    };
    h.app.select_session(None);
    h.app.catalog.launch = captured.clone();
    let Some(commands::Executed::Action(new)) = commands::execute("new", path.to_str().unwrap())
    else {
        panic!("/new <path> must run an action");
    };
    h.app.on_action(new);
    let validated = take_workspace_validated(&mut h).await;

    // Change the draft's selected Agent and create its new Session before the old validation
    // is delivered. Plain /new is the only navigation since the original request.
    h.app.catalog.selected_agent = Some(other_agent.clone());
    h.app.catalog.launch = LaunchSettings::default();
    h.app.on_action(Action::NewSession);
    h.until(|app| {
        app.current_ref()
            .is_some_and(|target| target.agent_id == other_agent)
    })
    .await;
    let foreground = h.app.current_ref().unwrap();
    let later = LaunchSettings {
        reasoning: Some(ReasoningPreference::High),
        ..Default::default()
    };
    h.app.catalog.launch = later.clone();
    h.app.feedback.flash = None;
    let launch_workspace = h.app.nav.launch_workspace.clone();
    let foreground_workspace = h.app.nav.workspace.clone();

    h.app.on_msg(validated);
    assert!(h.app.feedback.flash.is_none());
    assert!(!h.app.nav.loading_session);
    let created = take_msg(&mut h, |msg| matches!(msg, Msg::Created(..))).await;
    let Msg::Created(_, Ok(created_target)) = &created else {
        panic!("Host did not create the validated Session");
    };
    let created_target = created_target.session.clone();
    assert_eq!(created_target.agent_id, original.agent_id);
    assert_ne!(created_target, original);
    h.app.on_msg(created);
    assert!(h.app.feedback.flash.is_none());
    assert_eq!(h.app.nav.launch_workspace, launch_workspace);
    h.until(|app| app.resident.find(&created_target).is_some())
        .await;

    let info = h
        .native
        .client
        .session(created_target.session_id)
        .info(tasks::options())
        .await
        .unwrap();
    assert_eq!(Some(info.config.model), captured.model);
    assert_eq!(Some(info.config.reasoning), captured.reasoning);
    assert_eq!(info.config.web_search, captured.web_search);
    assert_eq!(
        Path::new(&info.config.workspace.unwrap().path),
        path.as_path()
    );
    assert_eq!(h.app.catalog.launch, later);
    assert_eq!(h.app.current_ref(), Some(foreground));
    assert_eq!(h.app.nav.workspace, foreground_workspace);
    assert_eq!(h.app.nav.launch_workspace, launch_workspace);
    assert!(
        h.app
            .feedback
            .flash
            .as_ref()
            .unwrap()
            .0
            .starts_with("New session in ")
    );
    h.finish().await;
}

#[tokio::test]
async fn foreground_new_with_path_sets_launch_workspace_after_opening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    let mut h = Harness::opened().await;
    let launch_workspace = h.app.nav.launch_workspace.clone();
    h.app.feedback.flash = None;
    h.app
        .on_action(Action::NewSessionIn(path.to_string_lossy().into_owned()));
    let created = take_msg(&mut h, |msg| matches!(msg, Msg::Created(..))).await;
    let Msg::Created(_, Ok(target)) = &created else {
        panic!("Host did not create the validated Session");
    };
    let target = target.session.clone();
    h.app.on_msg(created);
    assert_eq!(h.app.nav.launch_workspace, launch_workspace);
    assert!(h.app.feedback.flash.is_none());
    h.until(|app| app.current_ref().as_ref() == Some(&target))
        .await;
    assert_eq!(h.app.nav.launch_workspace.as_deref(), Some(path.as_path()));
    let (flash, _) = h.app.feedback.flash.as_ref().unwrap();
    assert!(flash.starts_with("New session in "));
    h.finish().await;
}

#[tokio::test]
async fn new_with_path_preserves_settings_on_validation_failure_and_reports_host_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::opened().await;
    h.app.select_session(None);
    let launch = LaunchSettings {
        reasoning: Some(ReasoningPreference::Low),
        ..Default::default()
    };
    h.app.catalog.launch = launch.clone();
    let workspace = h.app.nav.launch_workspace.clone();
    h.app.feedback.flash = None;
    h.app.on_action(Action::NewSessionIn(
        dir.path().join("missing").to_string_lossy().into_owned(),
    ));
    let invalid = take_workspace_validated(&mut h).await;
    assert_no_task_spawned(&mut h, |app| {
        app.on_msg(invalid);
    });
    assert_eq!(h.app.catalog.launch, launch);
    assert_eq!(h.app.nav.launch_workspace, workspace);
    assert!(h.app.feedback.flash.is_none());
    assert!(
        h.notices()
            .iter()
            .any(|n| n.contains("Workspace not found"))
    );

    // Simulate a stale Agent selection, then restore the real one before validation is delivered.
    h.app.catalog.selected_agent = Some(AgentId::new().unwrap());
    h.app.on_action(Action::NewSessionIn(
        dir.path().to_string_lossy().into_owned(),
    ));
    let validated = take_workspace_validated(&mut h).await;
    h.app.catalog.selected_agent = Some(h.native.target.agent_id.clone());
    h.app.on_msg(validated);
    let rejected = take_msg(&mut h, |msg| matches!(msg, Msg::Created(..))).await;
    assert!(matches!(rejected, Msg::Created(_, Err(_))));
    h.app.on_msg(rejected);
    assert!(!h.app.nav.loading_session);
    assert!(h.app.dock.pending_creations.is_empty());
    assert_eq!(h.app.nav.launch_workspace, workspace);
    assert!(h.app.feedback.flash.is_none());
    assert!(h.app.feedback.last_error.is_some());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn notices_expire_at_idle_but_error_details_remain_available() {
    let mut h = Harness::opened().await;
    h.app.feedback.notices.clear();
    h.app.feedback.flash = None;
    h.app.view.scrolled_at = None;
    assert!(!h.app.animating());
    assert!(h.app.next_expiry().is_none());

    h.app
        .notice(NoticeLevel::Usage, "Usage: /workspace <path|clear>");
    h.app.notice(NoticeLevel::Error, "Fixture error");
    assert!(!h.app.animating());
    let deadline = h
        .app
        .next_expiry()
        .expect("NoticeLevel::Usage must schedule an idle expiry wake deadline");

    tokio::time::advance(NOTICE_TTL + Duration::from_millis(1)).await;
    assert!(tokio::time::Instant::now() >= deadline);
    h.app.feedback.expire();
    assert!(h.notices().is_empty());
    assert_eq!(h.app.feedback.last_error.as_deref(), Some("Fixture error"));
    assert!(h.app.next_expiry().is_none());
    h.finish().await;
}
