use std::borrow::Cow;

use ratatui::style::Style;
use ratatui::text::Span;

use super::working::spinner;
use crate::app::{App, Sidebar, TaskFocus};
use crate::ui::chrome;
use crate::ui::theme::Styles;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RightKeyKind {
    Plain,
    InboxBadge,
}

/// The facts and keys that matter now, right of the activity: what Esc or
/// Enter would do, the agent inbox badge, a pause, the way back from a child,
/// and the single-line async task status summary (`ctrl+b`).
pub(super) fn right_keys(app: &App, styles: Styles) -> Vec<(RightKeyKind, Vec<Span<'static>>)> {
    let mut keys: Vec<(RightKeyKind, Vec<Span<'static>>)> = Vec::new();
    let faint = styles.faint();
    let plain = |text: Cow<'static, str>| (RightKeyKind::Plain, vec![Span::styled(text, faint)]);
    let key_pair = |key: &'static str, action: &'static str| {
        (
            RightKeyKind::Plain,
            chrome::key_hints(&[(key, action)], styles),
        )
    };
    if let Some(sidebar) = app.sidebar.as_ref().filter(|_| app.is_sidebar_visible()) {
        match sidebar {
            Sidebar::Sessions(sb) => {
                if sb.renaming.is_some() {
                    return vec![key_pair("enter", "save"), key_pair("esc", "cancel")];
                }
                let can_send = app.selected_session().is_some_and(|info| {
                    info.status.can_send()
                        && app.resident.current().is_some_and(|s| {
                            s.address() == crate::app::overlay::session_target(info)
                        })
                });
                match sb.focus {
                    TaskFocus::Detail => {
                        keys.push(key_pair("ctrl+f", "find"));
                        keys.push(key_pair("ctrl+o", "fold"));
                        keys.push(key_pair("ctrl+i", "inbox"));
                        keys.push(key_pair("ctrl+b", "tasks"));
                        keys.push(key_pair("ctrl+e", "full"));
                        keys.push(key_pair("↑↓/jk", "scroll"));
                        if can_send {
                            keys.push(key_pair("enter", "msg"));
                        }
                        keys.push(key_pair("←/esc", "list"));
                        return keys;
                    }
                    TaskFocus::List => {
                        if !sb.list.filter.is_empty() {
                            keys.push(key_pair("ctrl+u", "clear"));
                        }
                        keys.push(key_pair("type", "filter"));
                        keys.push(key_pair("ctrl+d", "del"));
                        keys.push(key_pair("ctrl+n", "rename"));
                        keys.push(key_pair("⇧tab", "scope"));
                        keys.push(key_pair("ctrl+b", "tasks"));
                        keys.push(key_pair("ctrl+e", "full"));
                        if can_send {
                            keys.push(key_pair("enter", "msg"));
                        }
                        keys.push(key_pair("esc", "close"));
                        return keys;
                    }
                    TaskFocus::Composer => {
                        // Fall through to standard Ctrl+E right_keys + `esc list`.
                    }
                }
            }
            Sidebar::Tasks(tb) => {
                let can_send = app.active_session_can_send();
                match tb.focus {
                    TaskFocus::Detail => {
                        keys.push(key_pair("ctrl+y", "copy"));
                        if !app.tasks_fallback_active() {
                            keys.push(key_pair("ctrl+f", "find"));
                            keys.push(key_pair("ctrl+esc", "stop"));
                        }
                        keys.push(key_pair("ctrl+o", "fold"));
                        keys.push(key_pair("ctrl+i", "inbox"));
                        keys.push(key_pair("ctrl+e", "full"));
                        keys.push(key_pair("↑↓/jk", "scroll"));
                        if can_send {
                            keys.push(key_pair("enter", "msg"));
                        }
                        keys.push(key_pair("←/esc", "list"));
                        return keys;
                    }
                    TaskFocus::List => {
                        if !tb.list.filter.is_empty() {
                            keys.push(key_pair("ctrl+u", "clear"));
                        }
                        keys.push(key_pair("type", "filter"));
                        keys.push(key_pair("ctrl+y", "copy"));
                        keys.push(key_pair("ctrl+g", "goto"));
                        keys.push(key_pair("ctrl+i", "inbox"));
                        keys.push(key_pair("→/tab", "scroll"));
                        keys.push(key_pair("ctrl+e", "full"));
                        if can_send {
                            keys.push(key_pair("enter", "msg"));
                        }
                        keys.push(key_pair("esc", "back"));
                        return keys;
                    }
                    TaskFocus::Composer => {
                        if app.tasks_fallback_active() {
                            keys.push(key_pair("esc", "list"));
                            return keys;
                        }
                        // Fall through to standard Ctrl+E right_keys + `esc list`.
                    }
                }
            }
        }
    }
    if !app.is_sidebar_visible()
        && let Some(label) = app.return_hint_label()
        && app.composer.is_empty()
    {
        keys.push(plain(label.into()));
    }
    let Some(session) = app.resident.current() else {
        return keys;
    };
    if app.has_interaction() {
        return keys;
    }
    let drafting = !app.composer.is_empty();
    let waiting_on_tasks = session.waiting_on_tasks().is_some();
    if session.paused() {
        keys.push(plain(
            if drafting {
                "paused · enter sends"
            } else {
                "paused · /continue resumes"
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
            let idle = idle.saturating_sub(failed);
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
            push_part(&mut group, "ctrl+b".into(), faint);
            keys.push((RightKeyKind::Plain, group));
        }
    }
    if app.active_split_focus() == Some(TaskFocus::Composer) {
        keys.push(key_pair("esc", "list"));
    }
    keys
}
