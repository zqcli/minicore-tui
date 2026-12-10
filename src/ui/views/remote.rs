//! Full-screen `/remote` connection and live status overlay.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::{App, overlay};
use crate::ui::chrome;
use crate::ui::theme::Styles;

use super::{ViewFeedback, styled};

#[allow(clippy::too_many_arguments)]
pub fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    app: &App,
    show_key: bool,
    scroll: usize,
    selection: Option<crate::app::selection::Drag>,
    feedback: Option<&ViewFeedback>,
) -> (usize, crate::app::selection::ViewSurface) {
    let Some(remote) = &app.host.remote else {
        let lines = vec![styled("Remote access is not running", styles.dim())];
        let (clamped, _, surface) = super::page::render(
            frame,
            area,
            styles,
            super::page::Page {
                title: "Remote",
                hints: &[("esc", "back")],
                filter: None,
                lines: &lines,
                scroll,
                selection,
                feedback,
            },
        );
        return (clamped, surface);
    };

    let proto = if remote.tls {
        "Remote WSS"
    } else {
        "Remote WS"
    };
    let badge = if remote.status.operator_is_network {
        if remote.status.connections > 1 {
            format!("web operating · {} clients", remote.status.connections)
        } else {
            "web operating".to_owned()
        }
    } else if remote.status.connections > 0 {
        format!("{} connected (read-only)", remote.status.connections)
    } else {
        "waiting for web".to_owned()
    };
    let title = format!("{proto} · {badge}");

    let content_w = usize::from(area.width.saturating_sub(2)).max(1);
    let lines = build_lines(app, remote, show_key, styles, content_w);
    let toggle_label = if show_key { "hide key" } else { "show key" };
    let hints = [
        ("c", "copy key"),
        ("u", "copy url"),
        ("s", toggle_label),
        ("r", "rotate key"),
        ("esc/q", "stop & return"),
    ];
    let (clamped, _, surface) = super::page::render(
        frame,
        area,
        styles,
        super::page::Page {
            title: &title,
            hints: &hints,
            filter: None,
            lines: &lines,
            scroll,
            selection,
            feedback,
        },
    );
    (clamped, surface)
}

fn build_lines(
    app: &App,
    remote: &crate::host::RemoteServer,
    show_key: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();

    // Live connection state banner
    if remote.status.operator_is_network {
        lines.push(Line::from(vec![
            Span::styled("● ", styles.success()),
            Span::styled("Web client is operating this Host", styles.bold()),
            Span::styled(" · terminal input paused", styles.meta()),
        ]));
    } else if remote.status.connections > 0 {
        lines.push(Line::from(vec![
            Span::styled("● ", styles.accent()),
            Span::styled(
                format!(
                    "{} client(s) connected (read-only)",
                    remote.status.connections
                ),
                styles.text(),
            ),
        ]));
    } else {
        lines.push(Line::from(vec![
            Span::styled("○ ", styles.dim()),
            Span::styled(
                "Waiting for minicore-web to connect · terminal control handed off",
                styles.meta(),
            ),
        ]));
    }

    lines.push(Line::default());
    lines.push(chrome::section_header("Connection", styles));

    let scope_note = if remote.is_wildcard() {
        if remote.listen_addr.is_ipv6() {
            "external · all IPv6"
        } else {
            "external · all IPv4"
        }
    } else if remote.is_external() {
        "external"
    } else if remote.tls {
        "loopback"
    } else {
        "loopback · reverse proxy / CF -> WSS"
    };
    let listening = if remote.tls {
        format!("{} · TLS ({scope_note})", remote.listen_addr)
    } else {
        format!("{} · WS ({scope_note})", remote.listen_addr)
    };
    let key_display = if show_key {
        remote.access_key.clone()
    } else {
        "•".repeat(remote.access_key.len())
    };
    let clients = match (remote.status.connections, remote.status.operator_is_network) {
        (0, _) => "none".to_owned(),
        (1, true) => "1 connected · operating".to_owned(),
        (n, true) => format!("{n} connected · 1 operating"),
        (n, false) => format!("{n} connected · read-only"),
    };
    let control = if remote.status.operator_is_network {
        "web (operator) · terminal read-only"
    } else {
        "available for web · terminal read-only"
    };

    let connection_facts = vec![
        ("address", remote.display_url.clone(), Some(styles.accent())),
        ("listening", listening, None),
        (
            "access key",
            key_display,
            Some(if show_key {
                styles.bold()
            } else {
                styles.dim()
            }),
        ),
        ("clients", clients, None),
        ("control", control.to_owned(), None),
    ];
    lines.extend(chrome::kv_lines(&connection_facts, styles, width));

    lines.push(Line::default());
    lines.push(chrome::section_header("Live Host", styles));

    let (session_label, workspace_label, model_label) = match app.resident.current() {
        Some(session) => {
            let label = match &session.info.title {
                Some(title) if !title.trim().is_empty() => format!(
                    "{title} · {}",
                    overlay::short_session_id(session.info.id.as_str())
                ),
                _ => session.info.id.to_string(),
            };
            let ws = session
                .info
                .config
                .workspace
                .as_ref()
                .map_or_else(|| "none".to_owned(), |w| w.path.clone());
            let model = format!(
                "{} · {}",
                session.info.config.model,
                crate::ui::sheets::reasoning_label(session.info.config.reasoning)
            );
            (label, ws, model)
        }
        None => (
            "none".to_owned(),
            app.nav.workspace.display().to_string(),
            app.model_id().unwrap_or("default").to_owned(),
        ),
    };
    let activity = app.status_label().unwrap_or("idle").to_owned();
    let tasks = overlay::async_tasks(app);
    let tasks_label = if tasks.is_empty() {
        "none".to_owned()
    } else {
        let running = tasks.iter().filter(|t| t.is_running(app)).count();
        format!("{running} running · {} total", tasks.len())
    };
    let host_facts = vec![
        ("session", session_label, None),
        ("workspace", workspace_label, None),
        ("model", model_label, None),
        ("activity", activity, None),
        ("async tasks", tasks_label, None),
    ];
    lines.extend(chrome::kv_lines(&host_facts, styles, width));

    if remote.is_external() && !remote.tls {
        lines.push(Line::default());
        lines.extend(crate::wrap::wrapped(
            "⚠ Exposed on non-loopback interface over plain WS · use a trusted LAN or TLS reverse proxy (access key still required).",
            width,
            styles.warning(),
        ));
    }

    if remote.is_wildcard() && !remote.used_public_url {
        lines.push(Line::default());
        let hint = if remote.listen_addr.is_ipv6() {
            "Note: listening on all IPv6 interfaces; connect using this machine's IPv6/IPv4 address or set remote.public_url in tui.json."
        } else {
            "Note: listening on all IPv4 interfaces; connect using this machine's LAN/public IP or set remote.public_url in tui.json."
        };
        lines.extend(crate::wrap::wrapped(hint, width, styles.dim()));
    }

    if remote.workspace_roots_empty {
        lines.push(Line::default());
        lines.push(styled(
            "Note: host.json workspace_roots is empty; configure workspace_roots to browse or create directories from minicore-web.",
            styles.dim(),
        ));
    }

    lines
}
