use minicore_host_core::{ApprovalRisk, InteractionRequestData};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::Session;
use crate::ui::panel::{FilterBar, FooterItem, Kind, Row, Sheet, Tone, body_lines, truncate};
use crate::ui::theme::Styles;

pub(super) fn interaction_sheet_for(
    session: &Session,
    styles: Styles,
    width: u16,
    room: u16,
) -> Option<Sheet> {
    let interaction = session.interaction.as_ref()?;
    let InteractionRequestData::Approval { prompt, risk } = interaction.request();
    let options = vec!["Allow once".to_owned(), "Deny".to_owned()];
    let level = match risk {
        ApprovalRisk::Low => "low",
        ApprovalRisk::Medium => "medium",
        ApprovalRisk::High => "high",
    };
    let heading = format!("Risk: {level}");
    let mut sheet = if interaction.tool_name() == "apply_patch" && prompt.contains('\n') {
        let mut sheet = approval_controls(&options, interaction.selected).status(heading);
        patch_review(
            &mut sheet,
            prompt,
            interaction.review_page,
            width,
            room,
            styles,
        );
        sheet
    } else {
        let call = session.transcript.tool_calls().find(|call| {
            call.key.turn_id() == Some(&interaction.turn_id)
                && call.key.tool_call_id() == interaction.tool_call_id()
        });
        let subject = Subject {
            tool: call.map_or(interaction.tool_name(), |call| call.name.as_str()),
            detail: call.map_or("", |call| call.detail.as_str()),
            input: call.and_then(|call| call.expanded_input()),
        };
        approval_sheet(prompt, &subject, &options, interaction.selected, styles).status(heading)
    };
    if interaction.submitted {
        sheet.footer = vec![FooterItem::prompt(
            "Answer submitted · waiting for Host confirmation",
            Tone::Accent,
        )];
    }
    Some(sheet)
}

/// The approval lists Host's resolved operations, not paths inferred from a diff preview.
fn patch_review(
    sheet: &mut Sheet,
    prompt: &str,
    requested: usize,
    width: u16,
    room: u16,
    styles: Styles,
) {
    use crate::wrap::{char_breaks, sanitize};

    let width = usize::from(width);
    let prompt = sanitize(prompt);
    let rows: Vec<_> = prompt
        .lines()
        .flat_map(|line| {
            char_breaks(line, width)
                .into_iter()
                .map(move |range| &line[range])
        })
        .collect();
    // Keep the answer rows visible. Wrapping before paging preserves even the
    // tail of a long path when the approval is open in a split or narrow pane.
    let per_page = usize::from(room.saturating_sub(sheet.height())).max(1);
    sheet.page_count = rows.len().div_ceil(per_page);
    let page = requested.min(sheet.page_count.saturating_sub(1));
    sheet.body = rows
        .iter()
        .skip(page * per_page)
        .take(per_page)
        .map(|row| Line::styled((*row).to_owned(), styles.text()))
        .collect();
    if sheet.page_count > 1 {
        let keys = if page == 0 {
            "→"
        } else if page + 1 == sheet.page_count {
            "←"
        } else {
            "←/→"
        };
        sheet
            .footer
            .insert(0, FooterItem::key(keys, "review paths"));
        if let Some(status) = sheet.status.as_mut() {
            status.push_str(&format!(" · Page {}/{}", page + 1, sheet.page_count));
        }
    }
}

/// What an interaction is about: the tool, its one-line detail (a path, a
/// command) and the start of its input (the content or script it would run).
pub(super) struct Subject<'a> {
    pub(super) tool: &'a str,
    pub(super) detail: &'a str,
    pub(super) input: Option<&'a str>,
}

/// Input lines an approval shows before it says how many more there are.
const INPUT_PREVIEW: usize = 6;
/// The same for the diff of an `edit` or a patch.
const DIFF_PREVIEW: usize = 12;

/// The sheet for a pending approval: the question, what would run, and the
/// approval's two rows.
pub(super) fn approval_sheet(
    prompt: &str,
    subject: &Subject<'_>,
    options: &[String],
    selected: usize,
    styles: Styles,
) -> Sheet {
    let mut body = body_lines(prompt, 72, styles.text());
    if !subject.tool.is_empty() {
        body.push(Line::from(vec![
            Span::styled(format!("{}  ", subject.tool), styles.title()),
            Span::styled(
                truncate(subject.detail.lines().next().unwrap_or(""), 100),
                styles.text(),
            ),
        ]));
    }
    if let Some(input) = subject.input.filter(|input| !input.trim().is_empty()) {
        let diff = matches!(subject.tool, "edit" | "apply_patch" | "patch");
        let lines: Vec<&str> = input
            .lines()
            .filter(|line| !diff || !is_diff_header(line))
            .collect();
        let cap = if diff { DIFF_PREVIEW } else { INPUT_PREVIEW };
        for line in lines.iter().take(cap) {
            let style = if diff {
                diff_style(line, styles)
            } else {
                styles.dim()
            };
            body.push(Line::styled(format!("  {}", truncate(line, 100)), style));
        }
        if lines.len() > cap {
            body.push(Line::styled(
                format!("  … {} more lines", lines.len() - cap),
                styles.faint(),
            ));
        }
    }
    approval_controls(options, selected).body(body)
}

fn approval_controls(options: &[String], selected: usize) -> Sheet {
    let rows = options
        .iter()
        .enumerate()
        .map(|(index, option)| match index {
            0 => Row::new(option.clone(), "y").tone(Tone::Success),
            1 => Row::new(option.clone(), "n").tone(Tone::Failure),
            _ => Row::new(option.clone(), ""),
        })
        .collect();
    Sheet::new("Approval")
        .kind(Kind::Column)
        .rows(rows)
        .selected(Some(selected))
        .footer(vec![
            FooterItem::key("enter", "confirm"),
            FooterItem::key("y", "allow"),
            FooterItem::key("n", "deny"),
            FooterItem::key("esc", "deny"),
        ])
}

/// The envelope lines of an `edit` diff or a patch, which say nothing the card does not.
fn is_diff_header(line: &str) -> bool {
    [
        "--- before",
        "+++ after",
        "--- a/",
        "+++ b/",
        "@@",
        "*** Begin Patch",
        "*** End Patch",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

fn diff_style(line: &str, styles: Styles) -> Style {
    match line.as_bytes().first() {
        Some(b'+') => styles.success(),
        Some(b'-') => styles.failure(),
        _ => styles.dim(),
    }
}

/// The find bar: unified `/ query▌` input row inside the sheet, match position on the right.
pub(super) fn find_sheet(query: &str, total: usize, current: usize) -> Sheet {
    let status = match total {
        0 => "no matches".to_owned(),
        _ => format!("{} of {total}", current + 1),
    };
    Sheet::new("Find")
        .status(status)
        .filter_bar(FilterBar::filter(query, true).placeholder("type to search transcript…"))
        .footer(vec![
            FooterItem::key("enter", "next"),
            FooterItem::key("shift+enter", "previous"),
            FooterItem::key("esc", "close"),
        ])
}
