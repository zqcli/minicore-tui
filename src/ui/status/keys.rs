use std::borrow::Cow;

use minicore_host_protocol::SessionRef;
use ratatui::style::Style;
use ratatui::text::Span;

use super::working::spinner;
use crate::app::{App, Session, Sidebar, TaskFocus};
use crate::ui::theme::Styles;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RightKeyKind {
    Plain,
    InboxBadge,
}

/// Use the view's filtered selection, including read-only tasks without a live target.
/// The last pair is always the exit; earlier pairs are in fitting priority order.
pub(in crate::ui) fn sidebar_hints(
    app: &App,
    selected: bool,
    target: Option<&SessionRef>,
) -> Vec<(&'static str, &'static str)> {
    let Some(sidebar) = app.sidebar.as_ref().filter(|_| app.overlay.is_none()) else {
        return Vec::new();
    };
    if matches!(sidebar, Sidebar::Sessions(sb) if sb.renaming.is_some()) {
        return vec![("enter", "save"), ("esc", "cancel")];
    }
    let current = app.resident.current();
    let live = current.filter(|session| target.is_some_and(|t| session.address() == *t));
    let enter = live.and_then(|session| {
        if session.interaction.is_some() {
            Some("review")
        } else {
            session.status().can_send().then_some("message")
        }
    });
    let mut hints = Vec::with_capacity(4);
    match sidebar.focus() {
        TaskFocus::List => {
            if selected {
                hints.push(("→/tab", "read"));
            }
            if let Some(action) = enter {
                hints.push(("enter", action));
            }
            match sidebar {
                Sidebar::Sessions(_) if selected || current.is_some() => {
                    hints.push(("ctrl+b", "tasks"));
                }
                Sidebar::Tasks(_) => hints.push(("ctrl+r", "sessions")),
                _ => {}
            }
            hints.push(("esc", "close"));
        }
        TaskFocus::Detail => {
            if live.is_some() || (selected && matches!(sidebar, Sidebar::Tasks(_))) {
                hints.push(("↑↓", "scroll"));
            }
            if live.is_some() {
                hints.push(("ctrl+f", "find"));
            }
            if let Some(action) = enter {
                hints.push(("enter", action));
            }
            hints.push(("esc", "list"));
        }
        TaskFocus::Composer => {
            // Approval, text selection and queue editing consume Esc before the sidebar.
            if live.is_none()
                || (!app.has_interaction()
                    && app.composer.selection().is_none()
                    && app.dock.inbox_edit.is_none())
            {
                hints.push(("esc", "list"));
            }
        }
    }
    hints
}

/// The facts and keys that matter now, right of the activity: what Esc or
/// Enter would do, the agent inbox badge, a pause, the way back from a child,
/// and the single-line async task status summary (`ctrl+b`).
pub(super) fn right_keys(
    app: &App,
    target: Option<&Session>,
    styles: Styles,
    waiting_on_tasks: bool,
) -> Vec<(RightKeyKind, Vec<Span<'static>>)> {
    let mut keys: Vec<(RightKeyKind, Vec<Span<'static>>)> = Vec::new();
    let faint = styles.faint();
    let plain = |text: Cow<'static, str>| (RightKeyKind::Plain, vec![Span::styled(text, faint)]);
    if !app.is_sidebar_visible()
        && let Some(label) = app.return_hint_label()
        && app.composer.is_empty()
    {
        keys.push(plain(label.into()));
    }
    let Some(session) = target else {
        return keys;
    };
    if session.interaction.is_some() {
        return keys;
    }
    // Only draft actions require editor focus. Ctrl+Esc and the session's
    // activity, task counts and inbox are shared by all three panes.
    let drafting = !app.composer.is_empty()
        && app
            .active_split_focus()
            .is_none_or(|focus| focus == TaskFocus::Composer);
    if session.paused() {
        keys.push(plain(
            if drafting {
                "enter sends"
            } else {
                "/continue resumes"
            }
            .into(),
        ));
    } else if drafting && waiting_on_tasks {
        keys.push(plain("enter wakes main · alt+enter follow-up".into()));
    } else if drafting && (session.is_busy() || session.compacting()) {
        keys.push(plain("enter steer · alt+enter follow-up".into()));
    } else if session.is_busy() || session.compacting() {
        keys.push(plain("ctrl+esc interrupt".into()));
    }
    if !app.is_tasks_sidebar_visible() {
        let tasks = crate::app::overlay::task_items(app);
        let (agent_steer, agent_follow) = crate::app::inbox::agent_inbox_counts(app, &tasks);
        if agent_steer > 0 || agent_follow > 0 {
            let mut badge = Vec::new();
            if agent_steer > 0 {
                badge.push(Span::styled(format!("{agent_steer}⇥"), styles.warning()));
            }
            if agent_follow > 0 {
                if !badge.is_empty() {
                    badge.push(Span::raw(" "));
                }
                badge.push(Span::styled(format!("{agent_follow}↳"), styles.meta()));
            }
            badge.push(Span::styled(" · /inbox", faint));
            keys.push((RightKeyKind::InboxBadge, badge));
        }
        if !tasks.is_empty() {
            let crate::app::overlay::TaskCounts {
                needs_input,
                running,
                blocked,
                paused,
                idle,
                failed,
                closed,
            } = crate::app::overlay::task_counts(app, &tasks);
            let main_actively_working = session.is_busy() && !waiting_on_tasks;
            let mut group = vec![Span::styled("Tasks: ", styles.meta())];
            let mut first_part = true;
            let mut push_part =
                |group: &mut Vec<Span<'static>>, text: Cow<'static, str>, style: Style| {
                    if !first_part {
                        group.push(Span::styled(" · ", styles.meta()));
                    }
                    first_part = false;
                    group.push(Span::styled(text, style));
                };
            if needs_input > 0 {
                push_part(
                    &mut group,
                    format!("⚠ {needs_input} needs input").into(),
                    styles.warning(),
                );
            }
            if running > 0 {
                let label = if !main_actively_working {
                    format!(
                        "{} {running} running",
                        spinner(app.feedback.started.elapsed())
                    )
                } else {
                    format!("{running} running")
                };
                push_part(&mut group, label.into(), styles.accent());
            }
            if blocked > 0 {
                push_part(
                    &mut group,
                    format!("{blocked} blocked").into(),
                    styles.failure(),
                );
            }
            if paused > 0 {
                push_part(
                    &mut group,
                    format!("{paused} paused").into(),
                    styles.warning(),
                );
            }
            if failed > 0 {
                push_part(
                    &mut group,
                    format!("{failed} failed").into(),
                    styles.failure(),
                );
            }
            if idle > 0 {
                push_part(&mut group, format!("{idle} idle").into(), styles.dim());
            }
            if closed > 0 {
                push_part(
                    &mut group,
                    format!("{closed} closed").into(),
                    styles.faint(),
                );
            }
            if !app.is_sidebar_visible() {
                push_part(&mut group, "ctrl+b".into(), faint);
            }
            keys.push((RightKeyKind::Plain, group));
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::overlay::{SessionsSidebar, TasksSidebar};

    #[test]
    fn sidebar_hints_follow_the_selection_without_repeating_in_activity() {
        let mut app = crate::ui::snapshots::app();
        let root = app.resident.current().unwrap().address();
        app.sidebar = Some(Sidebar::Tasks(TasksSidebar::new(root.clone())));
        assert_eq!(
            sidebar_hints(&app, false, None),
            [("ctrl+r", "sessions"), ("esc", "close")]
        );
        assert!(right_keys(&app, None, app.view.styles, false).is_empty());
        app.tasks_sidebar_mut().unwrap().focus = TaskFocus::Detail;
        assert_eq!(
            sidebar_hints(&app, true, None),
            [("↑↓", "scroll"), ("esc", "list")]
        );

        let sessions = SessionsSidebar::new(app.session_rows(), Some(root.clone()));
        app.sidebar = Some(Sidebar::Sessions(sessions));
        assert_eq!(
            sidebar_hints(&app, true, Some(&root)),
            [
                ("→/tab", "read"),
                ("enter", "message"),
                ("ctrl+b", "tasks"),
                ("esc", "close")
            ]
        );
        assert!(right_keys(&app, app.resident.current(), app.view.styles, false).is_empty());
        app.sidebar = Some(Sidebar::Sessions(SessionsSidebar::new(Vec::new(), None)));
        let empty = sidebar_hints(&app, false, None);
        assert!(!empty.contains(&("→/tab", "read")));
        assert!(!empty.contains(&("enter", "message")));
    }
}
