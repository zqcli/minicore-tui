use minicore_host_protocol::SessionStatus;
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;

use super::*;
use crate::ui::snapshots::{self, Fixture};

fn fixture() -> Fixture {
    let mut app = snapshots::app();
    open(&mut app);
    app
}

fn open(app: &mut App) {
    let current = app.resident.current().map(crate::app::Session::address);
    app.sidebar = Some(crate::app::Sidebar::Sessions(
        crate::app::overlay::SessionsSidebar::new(app.session_rows(), current),
    ));
}

fn screen(app: &mut App, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 22)).unwrap();
    let styles = app.view.styles;
    terminal
        .draw(|frame| {
            let area = frame.area();
            render(frame, area, styles, app);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    (0..buffer.area.height)
        .map(|y| {
            let mut row: String = (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            row.push('\n');
            row
        })
        .collect()
}

#[test]
fn wide_view_draws_the_list_and_its_live_transcript() {
    let mut app = fixture();
    app.resident
        .current_mut()
        .unwrap()
        .transcript
        .push(crate::transcript::Block::User {
            text: "Message shown in the live pane".into(),
            kind: crate::transcript::UserKind::Prompt,
            at: None,
            expanded: None,
        });
    let frame = screen(&mut app, 112);
    let hits = app.sessions_sidebar().unwrap().hit;
    assert!(hits.list_area.right() < hits.detail_area.x);
    assert!(hits.list_area.width <= 36);
    assert!(frame.contains("Cache the parser"));
    assert!(frame.contains("Message shown in the live pane"));
    let title = frame.lines().next().unwrap();
    assert!(title.contains("→/tab read  enter message  ctrl+b tasks  esc close"));
    assert!(!frame.contains('◆'));
    let tasks = app.sessions_sidebar().unwrap().tasks_hit.unwrap();
    let row = frame.lines().nth(usize::from(tasks.y)).unwrap();
    assert!(row.contains("Tasks 0"), "{row}");
    assert_eq!(usize::from(tasks.width), "Tasks 0".len());
}

#[test]
fn narrow_view_switches_between_list_and_detail() {
    let mut app = fixture();
    let narrow = screen(&mut app, 48);
    let top = narrow.lines().next().unwrap();
    assert!(
        top.contains("→/tab read") && top.contains("esc close"),
        "{top}"
    );
    assert!(!top.contains("ctrl+b"), "{top}");
    assert!(narrow.contains("All (1)"));
    assert!(app.sessions_sidebar().unwrap().hit.detail_area.is_empty());
    if let Some(sb) = app.sessions_sidebar_mut() {
        sb.focus = TaskFocus::Detail;
        sb.detail_open = true;
    }
    let frame = screen(&mut app, 78);
    assert!(frame.contains("No messages yet"));
    assert!(app.sessions_sidebar().unwrap().hit.list_area.is_empty());
    assert!(app.sessions_sidebar().unwrap().tab_hits.is_empty());
}

#[test]
fn recently_tab_stays_visible_and_clickable_in_a_compact_list() {
    let mut app = fixture();
    let single = screen(&mut app, 112);
    assert!(single.contains("[All] Active  Recently"), "{single}");
    let wide = screen(&mut app, 180);
    assert!(wide.contains("[All (1)] Active (0)  Recently ("), "{wide}");

    let mut other = app.catalog.agents[0].sessions[0].clone();
    other.id = "12345600000000000099".parse().unwrap();
    other.workspace = Some(serde_json::from_value(json!({"path":"/work/other-ws"})).unwrap());
    app.catalog.agents[0].sessions.push(other);
    open(&mut app);
    let multi = screen(&mut app, 112);
    assert!(multi.contains("[All] Active  Recently"), "{multi}");
    let tabs = &app.sessions_sidebar().unwrap().tab_hits;
    let hit = app.sessions_sidebar().unwrap().hit;
    assert_eq!(tabs.len(), 3);
    assert_eq!(tabs[2].1, SessionScope::Recently);
    assert_eq!(tabs[2].0.y, hit.list_area.y + 1);
    assert!(hit.list_item_at(tabs[2].0.x, tabs[2].0.y, 2).is_none());
    assert!(
        hit.list_item_at(hit.list_area.x, hit.list_area.y + 2, 2)
            .is_none()
    );
    assert_eq!(
        hit.list_item_at(hit.list_area.x, hit.list_area.y + 3, 2),
        Some(0)
    );

    app.catalog.agents[0].sessions[1].last_outcome =
        Some(minicore_host_protocol::TurnOutcome::Failed);
    let failed = screen(&mut app, 112);
    let meta = failed.lines().find(|line| line.contains("123456")).unwrap();
    assert!(
        meta.contains("Coder · 123456") && !meta.contains("other-ws") && !meta.contains("failed"),
        "{failed}"
    );
}

#[test]
fn rename_replaces_the_filter_in_place() {
    let mut app = fixture();
    let target = app.resident.current().unwrap().address();
    if let Some(sb) = app.sessions_sidebar_mut() {
        sb.renaming = Some((target, "New title".into()));
    }
    let frame = screen(&mut app, 112);
    let filter_y = usize::from(app.sessions_sidebar().unwrap().hit.list_area.y);
    assert!(
        frame
            .lines()
            .nth(filter_y)
            .unwrap()
            .starts_with("Rename: New title▎")
    );
    assert!(
        frame
            .lines()
            .nth(filter_y + 1)
            .unwrap()
            .starts_with("[All]")
    );
}

#[test]
fn session_row_identity_stays_fixed_across_workspace_and_status_changes() {
    let mut app = fixture();
    app.catalog.agents[0].name = "Main Agent".into();
    let mut child = app.catalog.agents[0].sessions[0].clone();
    child.id = format!("{:020}", 99).parse().unwrap();
    child.title = Some("Child result".into());
    let parent = app.resident.current().unwrap().address();
    child.delegated_by = Some(parent.clone());
    child.delegation_root = Some(parent.clone());
    child.status = SessionStatus::WaitingInput;
    child.pending_interactions = 1;
    app.catalog.agents[0].sessions.push(child);
    open(&mut app);
    let frame = screen(&mut app, 112);
    let hits = app.sessions_sidebar().unwrap().hit;
    let lines = frame.lines().collect::<Vec<_>>();
    let parent_row = lines
        .iter()
        .position(|line| line.starts_with("▎○ Cache the parser"))
        .unwrap();
    let identity = "▎  Main Agent · 000000";
    assert_eq!(
        lines[parent_row + 1].split('│').next().unwrap().trim_end(),
        identity
    );
    let tasks = app.sessions_sidebar().unwrap().tasks_hit.unwrap();
    assert!(tasks.x >= hits.detail_area.x && tasks.right() <= hits.detail_area.right());
    assert!(lines[usize::from(tasks.y)].contains("Tasks 1"));
    assert_eq!(usize::from(tasks.width), "Tasks 1".len());

    // Neither a different workspace nor a failure should displace the Agent label.
    app.nav.workspace = "/work/elsewhere".into();
    snapshots::failed_turn(&mut app, "Request failed");
    for unseen in [true, false] {
        app.resident.current_mut().unwrap().unseen = unseen;
        let frame = screen(&mut app, 112);
        let row = frame.lines().nth(parent_row + 1).unwrap();
        assert_eq!(
            row.split('│').next().unwrap().trim_end(),
            identity,
            "{frame}"
        );
        assert!(frame.contains("▎✗ Cache the parser"), "{frame}");
        assert!(
            frame.contains("idle · failed") && frame.contains("Tasks 1"),
            "{frame}"
        );
    }
}
