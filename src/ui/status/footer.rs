use std::path::Path;

use minicore_host_protocol::{ApprovalMode, WebSearchMode};
use ratatui::text::{Line, Span};

use super::{fit, spans_width};
use crate::app::{App, Session};
use crate::ui::theme::Styles;
use crate::ui::{chrome, sheets};
use crate::usage::{
    CurrentRequestUsage, format_compact_speed, format_compact_tokens, latest_response_speed_tok_s,
};
use crate::wrap;

/// Left-to-right footer: `▸ dir@branch · model/reasoning · web · auto/ask ·
/// title · 1 running`, with current-request usage & context window occupancy
/// (`used/limit (pct%) ↓out Rcache`, matching `/usage`) pinned on the right.
/// Fold cache, speed and output before shortening the title, branch and badges.
pub(super) fn footer(
    app: &App,
    styles: Styles,
    width: u16,
) -> (Line<'static>, Option<(usize, usize)>) {
    let width = usize::from(width);
    let session = app.resident.current();

    let workspace_path = match session {
        Some(session) => session
            .info
            .config
            .workspace
            .as_ref()
            .map(|workspace| Path::new(&workspace.path)),
        None => app.nav.launch_workspace.as_deref(),
    };
    let workspace = workspace_path.map_or_else(
        || "no workspace".to_owned(),
        |path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        },
    );
    let branch = session
        .filter(|session| session.info.config.workspace.is_some())
        .and_then(|session| session.branch.as_deref());

    // P0: `model/reasoning` (preserves hyphens verbatim).
    let mut model = app.model_id().map_or_else(Vec::new, |id| {
        let label = wrap::truncate(&footer_model_label(app, id), 28);
        let mut spans = vec![Span::styled(label, styles.text())];
        if let Some(level) = app.reasoning() {
            spans.push(Span::styled(
                format!("/{}", sheets::reasoning_label(level)),
                styles.meta(),
            ));
        }
        spans
    });

    // Single-word lowercase feature/state badges with priority (`true` = foldable into `+N`).
    let mut badges: Vec<(bool, Vec<Span<'static>>)> = Vec::new();
    if matches!(
        app.web_search(),
        Some(WebSearchMode::Live | WebSearchMode::Cached)
    ) {
        badges.push((true, vec![Span::styled("web", styles.meta())]));
    }
    if let Some(session) = session {
        let approval = session.info.config.execution.approval;
        let is_auto = approval == ApprovalMode::Auto;
        badges.push((
            false,
            vec![Span::styled(
                crate::app::overlay::approval_label(approval),
                if is_auto {
                    styles.warning()
                } else {
                    styles.meta()
                },
            )],
        ));
        if session.paused() {
            badges.push((false, vec![Span::styled("paused", styles.warning())]));
        }
    }
    if app.host.remote.is_some() {
        badges.push((true, vec![Span::styled("remote", styles.accent())]));
    }

    let mut title = session
        .map(|session| {
            let label = session
                .info
                .title
                .clone()
                .unwrap_or_else(|| session.info.id.as_str().chars().take(6).collect());
            vec![Span::styled(
                wrap::sanitize(&label).into_owned(),
                styles.meta(),
            )]
        })
        .unwrap_or_default();
    let (working, input) = app.background_counts();
    let mut background = background_spans(working, input, styles);
    let mut name = wrap::truncate(&wrap::sanitize(&workspace), 20);
    let mut branch = branch.map_or_else(String::new, |b| {
        format!("@{}", wrap::truncate(&wrap::sanitize(b), 16))
    });
    // Every group after the workspace includes its leading ` · `.
    let group_width = |group: &[Span<'_>]| {
        if group.is_empty() {
            0
        } else {
            3 + spans_width(group)
        }
    };
    let left_width = 2
        + wrap::width(&name)
        + wrap::width(&branch)
        + group_width(&model)
        + badges.iter().map(|(_, b)| group_width(b)).sum::<usize>()
        + group_width(&title)
        + group_width(&background);
    // Reserve up to a third for identity and its gap; let long diagnostics
    // use any columns the left side does not need.
    let feedback_room = width - (left_width + 2).min(width / 3);
    let feedback = chrome::feedback_badge(&app.feedback, feedback_room, styles);
    let right = feedback.unwrap_or_else(|| {
        session.map_or_else(Vec::new, |session| {
            session_usage_spans(app, session, styles, width.saturating_sub(left_width + 2))
        })
    });
    let right_width = spans_width(&right);
    if right_width > 0 && right_width + 2 >= width {
        return (Line::from(fit(right, width)), None);
    }
    let room = if right_width == 0 {
        width
    } else {
        width.saturating_sub(right_width + 2)
    };

    let mut over = left_width.saturating_sub(room);
    if over > 0 && !title.is_empty() {
        let before = group_width(&title);
        let available = spans_width(&title).saturating_sub(over);
        title = if available < 2 {
            Vec::new()
        } else {
            fit(title, available)
        };
        over = over.saturating_sub(before - group_width(&title));
    }
    if over > 0 && !branch.is_empty() {
        let before = wrap::width(&branch);
        let available = before.saturating_sub(over);
        branch = if available < 3 {
            String::new()
        } else {
            wrap::truncate(&branch, available)
        };
        over = over.saturating_sub(before - wrap::width(&branch));
    }
    let mut folded = 0;
    while over > 0
        && let Some(pos) = badges.iter().rposition(|(foldable, _)| *foldable)
    {
        if folded == 0 {
            over += 5; // ` · +N`
        }
        over = over.saturating_sub(group_width(&badges.remove(pos).1));
        folded += 1;
    }
    if folded > 0 {
        if over == 0 {
            let count = Span::styled(format!("+{folded}"), styles.dim());
            badges.push((false, vec![count]));
        } else {
            over = over.saturating_sub(5);
        }
    }
    if over > 0 && working > 0 {
        let before = group_width(&background);
        background = background_spans(0, input, styles);
        over = over.saturating_sub(before - group_width(&background));
    }
    // Keep a recognizable folder and the approval/pause state even for long models.
    if over > 0 {
        let before = wrap::width(&name);
        name = wrap::truncate(&name, before.saturating_sub(over).max(6));
        over = over.saturating_sub(before - wrap::width(&name));
    }
    if over > 0 && model.len() > 1 {
        over = over.saturating_sub(model[1].width());
        model.truncate(1);
    }
    const MIN_MODEL_WIDTH: usize = 3;
    if over > 0 && input > 0 && spans_width(&model) < over + MIN_MODEL_WIDTH {
        over = over.saturating_sub(group_width(&background));
        background.clear();
    }
    if over > 0 && !model.is_empty() {
        let before = group_width(&model);
        let available = spans_width(&model).saturating_sub(over);
        model = if available < MIN_MODEL_WIDTH {
            Vec::new()
        } else {
            fit(model, available)
        };
        over = over.saturating_sub(before - group_width(&model));
    }
    let mut ident = identity(&name, &branch, over, styles);
    let workspace_cols = (!ident.is_empty()).then(|| (0, spans_width(&ident).min(room)));
    for group in std::iter::once(model)
        .chain(badges.into_iter().map(|(_, b)| b))
        .chain([title, background])
        .filter(|group| !group.is_empty())
    {
        if !ident.is_empty() {
            ident.push(Span::styled(" · ", styles.meta()));
        }
        ident.extend(group);
    }
    let mut spans = fit(ident, room);
    if right_width > 0 {
        let gap = width.saturating_sub(right_width + spans_width(&spans));
        if gap > 0 {
            spans.push(Span::raw(" ".repeat(gap)));
        }
        spans.extend(right);
    }
    (Line::from(spans), workspace_cols)
}

/// Latest-request usage, decode speed and context window occupancy
/// (`used/limit (pct%) ↓out Rcache 68.4t/s`) for the footer right edge,
/// reusing `usage::CurrentRequestUsage`, `usage::latest_response_speed_tok_s`
/// and `styles.ctx_bar` so footer numbers stay identical to `/usage`.
fn session_usage_spans(
    app: &App,
    session: &Session,
    styles: Styles,
    room: usize,
) -> Vec<Span<'static>> {
    let declared_window = app.declared_context_window(session);
    let current = CurrentRequestUsage::from_context(session.context.as_ref(), declared_window)
        .with_live(session.live.as_ref(), declared_window);
    let context = session.context.as_ref();
    let active_model = context
        .map(|ctx| {
            ctx.data
                .active_turn
                .as_ref()
                .map(|turn| turn.model.model.as_str())
                .unwrap_or(ctx.data.model.as_str())
        })
        .or_else(|| app.model_id());
    let speed = if current.covered_by_compaction {
        None
    } else {
        session.transcript.latest_response().and_then(|metrics| {
            let history = context
                .and_then(|ctx| ctx.data.history.as_ref())
                .filter(|history| history.position > metrics.position);
            if context.is_some_and(|ctx| ctx.data.occupancy.is_some())
                && history
                    .and_then(|history| history.latest_response.as_ref())
                    .is_some_and(|response| !response.valid_for_current_context)
            {
                return None;
            }
            latest_response_speed_tok_s(metrics, active_model)
        })
    };
    if !current.has_displayable_data() && speed.is_none() {
        return Vec::new();
    }

    let mut spans = Vec::with_capacity(4);
    if let Some(ratio) = current.context.format_ratio(false) {
        let style = current
            .context
            .pct
            .map_or_else(|| styles.meta(), |pct| styles.ctx_bar(pct));
        spans.push(Span::styled(ratio, style));
    } else if let Some(used) = current.context.used {
        spans.push(Span::styled(
            format!("ctx {}", format_compact_tokens(Some(used))),
            styles.meta(),
        ));
    }
    // Admit optional facts in priority order, then display cache before speed.
    let mut used = spans_width(&spans);
    let mut admit = |span: &Span<'_>| {
        used += usize::from(used > 0) + span.width();
        used <= room
    };
    let output = current
        .output
        .map(|n| {
            Span::styled(
                format!("↓{}", format_compact_tokens(Some(n))),
                styles.meta(),
            )
        })
        .filter(&mut admit);
    let speed = speed
        .map(|rate| Span::styled(format_compact_speed(rate), styles.meta()))
        .filter(&mut admit);
    let cache = current
        .cache_read
        .filter(|&n| n > 0)
        .map(|n| Span::styled(format!("R{}", format_compact_tokens(Some(n))), styles.dim()))
        .filter(admit);
    for span in [output, cache, speed].into_iter().flatten() {
        if !spans.is_empty() {
            spans.push(Span::raw(" "));
        }
        spans.push(span);
    }
    spans
}

/// Preserves hyphens and suffixes in the configured model ID verbatim (`gpt-6-luna`
/// stays `gpt-6-luna`). Strips `provider/` only when the leaf name is unique across
/// configured models.
fn footer_model_label(app: &App, id: &str) -> String {
    let leaf = id.rsplit('/').next().unwrap_or(id);
    let duplicate_leaf = app
        .catalog
        .models
        .iter()
        .filter(|m| m.model.as_str().rsplit('/').next() == Some(leaf))
        .count()
        > 1;
    if duplicate_leaf {
        wrap::sanitize(id).into_owned()
    } else {
        model_label(id)
    }
}

/// `2 running · 1 needs input` over the background sessions, only the
/// parts that are not zero; empty when none needs attention.
pub fn others(app: &App, styles: Styles) -> Vec<Span<'static>> {
    let (working, input) = app.background_counts();
    background_spans(working, input, styles)
}

fn background_spans(working: usize, input: usize, styles: Styles) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if working > 0 {
        spans.push(Span::styled(format!("{working} running"), styles.text()));
    }
    if input > 0 {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.push(Span::styled(
            format!("{input} needs input"),
            styles.warning(),
        ));
    }
    spans
}

/// Only the directory and critical state remain when `over` is nonzero.
fn identity(workspace: &str, branch: &str, over: usize, styles: Styles) -> Vec<Span<'static>> {
    let available = wrap::width(workspace).saturating_sub(over);
    if available == 0 || (available == 1 && over > 0) {
        return Vec::new();
    }
    let mut spans = vec![
        Span::styled("▸ ", styles.accent()),
        Span::styled(wrap::truncate(workspace, available), styles.text()),
    ];
    if !branch.is_empty() {
        spans.push(Span::styled(branch.to_owned(), styles.mint()));
    }
    spans
}

/// Keeps a configured model ID intact without rewriting hyphens to spaces or
/// stripping suffixes.
pub(super) fn model_label(id: &str) -> String {
    wrap::sanitize(id.rsplit('/').next().unwrap_or(id)).into_owned()
}
