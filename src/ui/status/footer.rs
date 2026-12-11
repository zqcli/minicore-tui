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

/// Left-to-right footer: `◆ dir@branch · model/reasoning · web · auto/ask ·
/// title · 1 running`, with current-request usage & context window occupancy
/// (`used/limit (pct%) ↓out Rcache`, matching `/usage`) pinned on the right.
/// Short of room: cache/output fold first, then title, then `dir@branch`, then
/// secondary single-word badges fold into `+N`; model and context % stay visible.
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
    let model_group = app.model_id().map_or_else(Vec::new, |id| {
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
            !is_auto,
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
    let background = others(app, styles);

    let assemble = |ident: &[Span<'static>],
                    model: &[Span<'static>],
                    badges: &[(bool, Vec<Span<'static>>)],
                    folded: usize,
                    title: &[Span<'static>],
                    bg: &[Span<'static>]|
     -> Vec<Span<'static>> {
        let mut groups: Vec<Vec<Span<'static>>> = Vec::with_capacity(badges.len() + 5);
        if !ident.is_empty() {
            groups.push(ident.to_vec());
        }
        if !model.is_empty() {
            groups.push(model.to_vec());
        }
        for (_, b) in badges {
            groups.push(b.clone());
        }
        if folded > 0 {
            groups.push(vec![Span::styled(format!("+{folded}"), styles.faint())]);
        }
        if !title.is_empty() {
            groups.push(title.to_vec());
        }
        if !bg.is_empty() {
            groups.push(bg.to_vec());
        }
        join(&groups, styles)
    };

    // Right side: latest-request usage, decode speed & context window percentage
    // (reusing `/usage`). Progressively drop `Rcache`, `t/s`, then `↓out` on narrow
    // terminals so `model/reasoning` and `used/limit (pct%)` both remain readable.
    let mandatory_badges: Vec<_> = badges
        .iter()
        .filter(|(foldable, _)| !*foldable)
        .cloned()
        .collect();
    let foldable_count = badges.len() - mandatory_badges.len();
    let min_left_width = spans_width(&assemble(
        &[],
        &model_group,
        &mandatory_badges,
        foldable_count,
        &[],
        &[],
    ));
    // Transient confirmation flashes (e.g. `✓ Copied!`) take the right edge
    // of the global footer uniformly across every screen (conversation, bottom
    // sheets, Tasks, and read-only full-screen panels).
    let right = if let Some((text, _)) = &app.feedback.flash {
        chrome::flash_badge(text, width, styles)
    } else {
        session.map_or_else(Vec::new, |session| {
            let full = session_usage_spans(app, session, styles, true, true, true);
            if full.is_empty() || min_left_width + spans_width(&full) + 2 <= width {
                return full;
            }
            let no_cache = session_usage_spans(app, session, styles, true, true, false);
            if min_left_width + spans_width(&no_cache) + 2 <= width {
                return no_cache;
            }
            let no_speed = session_usage_spans(app, session, styles, true, false, false);
            if min_left_width + spans_width(&no_speed) + 2 <= width {
                return no_speed;
            }
            session_usage_spans(app, session, styles, false, false, false)
        })
    };
    let right_width = spans_width(&right);
    if right_width > 0 && right_width + 2 >= width {
        return (Line::from(fit(right, width)), None);
    }
    let room = if right_width == 0 {
        width
    } else {
        width.saturating_sub(right_width + 2)
    };

    let mut folded = 0usize;
    let fixed_without_ident = spans_width(&assemble(
        &[],
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    ));
    let mut ident = identity(
        &workspace,
        branch,
        room.saturating_sub(fixed_without_ident + 3).max(8),
        styles,
    );

    // 1. Cut or drop the session title first.
    let over = spans_width(&assemble(
        &ident,
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    ))
    .saturating_sub(room);
    if over > 0 && !title.is_empty() {
        let own = spans_width(&title);
        title = if own < over + 2 {
            Vec::new()
        } else {
            fit(title, own - over)
        };
    }

    // 2. Shrink or drop `dir@branch` next.
    let over = spans_width(&assemble(
        &ident,
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    ))
    .saturating_sub(room);
    if over > 0 && !ident.is_empty() {
        let own = spans_width(&ident);
        ident = if own <= over + 4 {
            Vec::new()
        } else {
            identity(&workspace, branch, own - over, styles)
        };
    }

    // 3. Fold secondary single-word badges from the back into a single `+N` chip.
    while spans_width(&assemble(
        &ident,
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    )) > room
    {
        if let Some(pos) = badges.iter().rposition(|(foldable, _)| *foldable) {
            badges.remove(pos);
            folded += 1;
        } else {
            break;
        }
    }

    let ident_width = spans_width(&ident);
    let workspace_cols = (ident_width > 0).then(|| (0, ident_width.min(room)));
    let mut spans = fit(
        assemble(&ident, &model_group, &badges, folded, &title, &background),
        room,
    );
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
    include_output: bool,
    include_speed: bool,
    include_cache: bool,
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
    if include_output && let Some(out) = current.output {
        let prefix = if spans.is_empty() { "↓" } else { " ↓" };
        spans.push(Span::styled(
            format!("{prefix}{}", format_compact_tokens(Some(out))),
            styles.meta(),
        ));
    }
    if include_cache && let Some(cached) = current.cache_read.filter(|&v| v > 0) {
        let prefix = if spans.is_empty() { "R" } else { " R" };
        spans.push(Span::styled(
            format!("{prefix}{}", format_compact_tokens(Some(cached))),
            styles.dim(),
        ));
    }
    if include_speed && let Some(tok_s) = speed {
        let prefix = if spans.is_empty() { "" } else { " " };
        spans.push(Span::styled(
            format!("{prefix}{}", format_compact_speed(tok_s)),
            styles.meta(),
        ));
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
    let mut spans = Vec::new();
    if working > 0 {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.meta()));
        }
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

/// `◆ dir@branch` in at most `room` cells: the directory is cut first (to 6
/// cells at the least), then the branch goes, then the whole thing.
fn identity(
    workspace: &str,
    branch: Option<&str>,
    room: usize,
    styles: Styles,
) -> Vec<Span<'static>> {
    let branch = branch.map(|branch| format!("@{}", wrap::truncate(branch, 16)));
    let branch_width = branch.as_deref().map_or(0, wrap::width);
    let workspace = wrap::truncate(workspace, 20);
    let (name, branch) = if 2 + wrap::width(&workspace) + branch_width <= room {
        (workspace, branch)
    } else if room >= 2 + 6 + branch_width {
        (wrap::truncate(&workspace, room - 2 - branch_width), branch)
    } else if room >= 2 + 4 {
        (wrap::truncate(&workspace, room - 2), None)
    } else {
        return Vec::new();
    };
    let mut spans = vec![
        Span::styled("◆ ", styles.accent()),
        Span::styled(name, styles.text()),
    ];
    spans.extend(branch.map(|branch| Span::styled(branch, styles.mint())));
    spans
}

/// Keeps a configured model ID intact without rewriting hyphens to spaces or
/// stripping suffixes.
pub(super) fn model_label(id: &str) -> String {
    wrap::sanitize(id.rsplit('/').next().unwrap_or(id)).into_owned()
}

/// The non-empty groups joined by a meta separator.
fn join(groups: &[Vec<Span<'static>>], styles: Styles) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for group in groups.iter().filter(|group| !group.is_empty()) {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.extend(group.iter().cloned());
    }
    spans
}
