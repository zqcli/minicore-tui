use std::path::Path;

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::harness::Harness;
use crate::app::{Action, NoticeLevel, Overlay, commands};

async fn picker_loaded(h: &mut Harness) {
    h.until(|app| matches!(&app.overlay, Overlay::Workspace(picker) if picker.pending.is_none()))
        .await;
}

#[tokio::test]
async fn workspace_command_updates_open_session_and_launch_workspace_and_clear_detaches() {
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("other-repo");
    std::fs::create_dir(&other).unwrap();
    let other_canonical = other.canonicalize().unwrap();

    let mut h = Harness::opened().await;
    h.app
        .on_action(Action::SetWorkspace(other.to_string_lossy().into_owned()));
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
    h.app.on_action(Action::ClearWorkspace);
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.info.config.workspace.is_none())
    })
    .await;
    assert!(h.app.nav.launch_workspace.is_none());
    h.finish().await;
}

#[tokio::test]
async fn new_command_with_path_creates_session_bound_to_that_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("fresh-project");
    std::fs::create_dir(&project).unwrap();
    let project_canonical = project.canonicalize().unwrap();

    let mut h = Harness::opened().await;
    let first_id = h.app.resident.current().unwrap().info.id.clone();

    let executed = commands::execute("new", project.to_str().unwrap());
    assert_eq!(
        executed,
        Some(commands::Executed::Action(Action::NewSessionIn(
            project.to_string_lossy().into_owned()
        )))
    );
    h.app
        .on_action(Action::NewSessionIn(project.to_string_lossy().into_owned()));
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.info.id != first_id)
    })
    .await;
    let bound = h
        .app
        .resident
        .current()
        .unwrap()
        .info
        .config
        .workspace
        .as_ref()
        .expect("new session should bind target workspace");
    assert_eq!(
        Path::new(&bound.path).canonicalize().unwrap(),
        project_canonical
    );
    h.finish().await;
}

#[tokio::test]
async fn clicking_footer_workspace_opens_picker_and_navigates_and_creates_directory() {
    let dir = tempfile::tempdir().unwrap();
    let repo_a = dir.path().join("repo-a");
    let repo_b = dir.path().join("repo-b");
    std::fs::create_dir(&repo_a).unwrap();
    std::fs::create_dir(&repo_b).unwrap();
    for i in 0..12 {
        std::fs::create_dir(dir.path().join(format!("extra-{i:02}"))).unwrap();
    }
    let repo_a_canon = repo_a.canonicalize().unwrap();
    let repo_b_canon = repo_b.canonicalize().unwrap();

    let mut h = Harness::opened().await;
    h.app
        .on_action(Action::SetWorkspace(repo_a.to_string_lossy().into_owned()));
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

    // Left arrow ascends to parent (`dir`), where `repo-b/` is listed.
    h.press(KeyCode::Left);
    picker_loaded(&mut h).await;
    let Overlay::Workspace(picker) = &h.app.overlay else {
        panic!("workspace picker should stay open");
    };
    assert!(
        picker.entries.iter().any(|entry| entry.name == "repo-b"),
        "parent listing must contain sibling repo-b: {:?}",
        picker.entries
    );

    // Ctrl+N creates a brand-new folder `repo-c` inside `dir` and opens it.
    h.ctrl(KeyCode::Char('n'));
    h.type_text("repo-c");
    h.press(KeyCode::Enter);
    picker_loaded(&mut h).await;
    assert!(dir.path().join("repo-c").is_dir());

    // Filtering still finds folders outside the initial window.
    h.press(KeyCode::Left);
    picker_loaded(&mut h).await;
    h.type_text("repo-b");
    assert!(h.render_text(80, 20).contains("repo-b/"));

    // Page to the end, then select the intended folder using its scrolled row.
    h.ctrl(KeyCode::Char('u'));
    h.press(KeyCode::PageDown);
    h.press(KeyCode::PageDown);
    let screen = h.render_text(80, 20);
    let row = screen
        .lines()
        .position(|line| line.contains("repo-b/"))
        .unwrap();
    assert!(h.app.hits.sheet_hit.first > 0);
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: h.app.hits.sheet_hit.area.x + 1,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    }));
    h.press(KeyCode::Enter);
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
    h.until(|app| app.resident.current().is_some_and(|s| s.paused()))
        .await;
    assert!(
        h.app.feedback.flash.is_some(),
        "pause should flash feedback"
    );

    // Pressing Enter with an empty composer MUST NOT silently resume.
    h.app.on_action(Action::Submit { follow: false });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    while let Ok(msg) = h.messages.try_recv() {
        h.app.on_msg(msg);
    }
    assert!(
        h.app.resident.current().unwrap().paused(),
        "empty Enter must never silently unpause a paused session"
    );

    // Explicit `/continue` (`Action::Resume`) resumes and flashes feedback.
    h.app.on_action(Action::Resume);
    h.until(|app| app.resident.current().is_some_and(|s| !s.paused()))
        .await;

    // On a draft screen with no active session, `/pause` reports a usage notice.
    h.app.resident.select(None);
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
