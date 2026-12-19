//! Cached body layout and frame publication. Usage navigation belongs to reducers.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::{
    LaidOutLines, OverallRender, UsageChrome, UsageLayout, UsageLayoutKey, UsageSessionTarget,
    body_metrics, build_overall_layout, chrome::render_lines_with_body, heatmap_weeks_for_width,
    session,
};
use crate::app::usage::{UsageOverlay, UsagePlaceholder, UsageQueryState};
use crate::app::{App, Overlay};
use crate::ui::theme::Styles;
use crate::usage::UsageTab;

pub(in crate::ui::views) fn draw(frame: &mut Frame, area: Rect, app: &mut App, styles: Styles) {
    let Overlay::Usage(state) = &app.overlay else {
        return;
    };
    let mut layout = std::mem::take(&mut app.usage_cache.layout);
    let (targets, selected_target) = app.selected_usage_target();
    let has_targets = state.tab == UsageTab::Session && targets.len() > 1;
    let Some((body, show_targets)) = body_metrics(area, has_targets) else {
        app.hits.usage_hit = Default::default();
        app.view.view_surface = None;
        layout.painted_scroll = None;
        app.usage_cache.layout = layout;
        return;
    };
    let active = targets
        .get(selected_target)
        .unwrap_or(&UsageSessionTarget::Main);
    let title = (state.tab == UsageTab::Session)
        .then(|| session_title(app, active))
        .flatten();
    layout.update(app, state, active, body, styles);
    let chrome = UsageChrome {
        tab: state.tab,
        range: state.range,
        include_delegated: state.include_delegated,
        session_title: title.as_deref(),
        session_targets: targets,
        selected_target,
        scroll: state.scroll,
        reveal_session: state.reveal_session,
        session_row: layout.selected_row,
        can_copy: layout.can_copy,
    };
    let (hit, clamped, surface) = render_lines_with_body(
        frame,
        area,
        body,
        show_targets,
        styles,
        &chrome,
        &layout.body,
        app.view.selection,
    );
    layout.painted_scroll = layout.can_copy.then_some((state.scroll, clamped));
    app.usage_cache.layout = layout;
    app.hits.usage_hit = hit;
    app.view.view_surface = Some(surface);
}

fn session_title(app: &App, target: &UsageSessionTarget) -> Option<String> {
    let main = &app.resident.current()?.info;
    let title = main
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(main.id.as_str());
    Some(match target {
        UsageSessionTarget::Main => title.to_owned(),
        UsageSessionTarget::Subagent {
            label, ephemeral, ..
        } => format!(
            "{label} · subagent{}",
            if *ephemeral { " (memory)" } else { "" }
        ),
        UsageSessionTarget::Combined => format!("{title} · All"),
    })
}

impl UsageLayout {
    fn update(
        &mut self,
        app: &App,
        state: &UsageOverlay,
        active: &UsageSessionTarget,
        body: Rect,
        styles: Styles,
    ) {
        // Reserve 2 scrollbar columns upfront (matching `page`), so layout runs once.
        let content_w = usize::from(body.width.saturating_sub(2)).max(1);
        let projection = (state.tab == UsageTab::Session)
            .then(|| app.session_projection(active))
            .flatten();
        let context = projection
            .as_ref()
            .map(|data| (data.context, data.resident));
        let placeholder = match state.tab {
            UsageTab::Session => projection
                .is_none()
                .then(|| app.session_usage_placeholder(active)),
            UsageTab::Overall => match app.overall_usage_state() {
                Some(UsageQueryState::Ready(_)) => None,
                Some(UsageQueryState::Loading) => Some(UsagePlaceholder::Loading),
                Some(UsageQueryState::Failed) => Some(UsagePlaceholder::Failed),
                _ => Some(UsagePlaceholder::Missing),
            },
        };
        let key = UsageLayoutKey {
            cache_revision: app.usage_cache.revision,
            tab: state.tab,
            metric: state.metric,
            range: state.range,
            pane: state.pane,
            include_delegated: state.include_delegated,
            selected_session: state.selected_session,
            target: active.key(),
            placeholder,
            context,
            content_w,
            styles,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let session_stats = projection.map(|data| data.into_stats());
        let (lines, selected_row, can_copy) = if let Some(status) = placeholder {
            (status_lines(status, content_w, styles), None, false)
        } else {
            build_body(
                app,
                state,
                active,
                session_stats.as_ref(),
                content_w,
                styles,
            )
        };
        self.selected_row = selected_row;
        self.can_copy = can_copy;
        self.key = Some(key);
        self.body = LaidOutLines::new(lines);
        #[cfg(test)]
        {
            self.builds += 1;
        }
    }
}

fn build_body(
    app: &App,
    state: &UsageOverlay,
    active: &UsageSessionTarget,
    session_stats: Option<&crate::usage::SessionStats>,
    width: usize,
    styles: Styles,
) -> (Vec<Line<'static>>, Option<usize>, bool) {
    match state.tab {
        UsageTab::Session => {
            let stats = session_stats.expect("ready session projection");
            let combined = matches!(active, UsageSessionTarget::Combined);
            let lines = session::build_session_lines_scoped(stats, combined, width, styles);
            (lines, None, true)
        }
        UsageTab::Overall => {
            let stats = app
                .compute_current_overall_stats(state.metric, heatmap_weeks_for_width(width))
                .expect("ready overall projection");
            let (lines, row) = build_overall_layout(
                &OverallRender {
                    stats: &stats,
                    metric: state.metric,
                    range: state.range,
                    pane: state.pane,
                    selected_session: state.selected_session,
                },
                width,
                styles,
            );
            (lines, row, true)
        }
    }
}

fn status_lines(status: UsagePlaceholder, width: usize, styles: Styles) -> Vec<Line<'static>> {
    let (text, style) = match status {
        UsagePlaceholder::NoSession => ("No active session", styles.dim()),
        UsagePlaceholder::Missing => ("Usage unavailable", styles.dim()),
        UsagePlaceholder::Loading => ("Loading usage from Host…", styles.dim()),
        UsagePlaceholder::Failed => ("Usage unavailable · r retry", styles.failure()),
    };
    crate::wrap::wrap(text, width)
        .into_iter()
        .map(|row| Line::styled(row, style))
        .collect()
}
