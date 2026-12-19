use std::path::Path;

use ratatui::text::{Line, Span};

use super::COMPLETION_ROWS;
use crate::app::commands::COMMANDS;
use crate::app::{App, Overlay};
use crate::ui::blocks::plural;
use crate::ui::panel::{
    Cell, ColumnSpec, FilterBar, FooterItem, Kind, Row, Sheet, Tone, elide_path_left,
};
use crate::ui::theme::Styles;

/// Hotkey badges shown at the right edge of high-frequency slash commands.
fn command_hotkey(name: &str) -> Option<&'static str> {
    match name {
        "tasks" => Some("ctrl+b"),
        "sessions" => Some("ctrl+r"),
        "model" => Some("ctrl+l"),
        "reasoning" => Some("shift+tab"),
        "help" => Some("f1"),
        "unconfirmed" => Some("f8"),
        _ => None,
    }
}

/// Builds the lightweight semi-popup [`Sheet`] for `/` commands and `@` file
/// mentions, rendered directly above the pinned composer.
pub fn completion_sheet(app: &App, styles: Styles) -> Option<Sheet> {
    match &app.overlay {
        Overlay::Palette { selected } => {
            if app.template_query().is_some() {
                let rows: Vec<Row> = app
                    .palette_rows()
                    .into_iter()
                    .map(|(name, detail)| Row::new(name, detail))
                    .collect();
                let sheet = Sheet::new("Prompt templates")
                    .kind(Kind::Column)
                    .max_rows(COMPLETION_ROWS)
                    .status(plural(rows.len() as u64, "template"))
                    .footer(vec![
                        FooterItem::key("↑↓", "select"),
                        FooterItem::key("tab/enter", "fill"),
                        FooterItem::key("esc", "close"),
                    ]);
                return Some(if rows.is_empty() {
                    sheet.notes(vec![Line::styled("  No matching templates", styles.dim())])
                } else {
                    sheet.rows(rows).selected(Some(*selected))
                });
            }
            if let Some((cmd, _)) = app.palette_arg() {
                let current = app.current_value(cmd);
                let items = app.palette_rows();
                let rows: Vec<Row> = items
                    .into_iter()
                    .map(|(value, detail)| {
                        let is_current = current.as_deref() == Some(value.as_str());
                        Row::new(value, detail).mark(is_current)
                    })
                    .collect();
                let mut sheet = Sheet::new(format!("/{cmd}"))
                    .kind(Kind::Column)
                    .max_rows(COMPLETION_ROWS)
                    .status(plural(rows.len() as u64, "choice"))
                    .footer(vec![
                        FooterItem::key("↑↓", "select"),
                        FooterItem::key("tab", "fill"),
                        FooterItem::key("enter", "run"),
                        FooterItem::key("pgup/pgdn", "page"),
                        FooterItem::key("esc", "close"),
                    ]);
                if rows.is_empty() {
                    let reason = match cmd {
                        "network" => app.network_provider().err(),
                        _ => None,
                    }
                    .unwrap_or("No matching value");
                    sheet = sheet.notes(vec![Line::styled(format!("  {reason}"), styles.dim())]);
                } else {
                    sheet = sheet.rows(rows).selected(Some(*selected));
                }
                return Some(sheet);
            }
            let query = app.palette_query()?;
            let matched = app.palette_commands(query);
            let total = COMMANDS.len()
                + app.catalog.extensions.commands().count()
                + app.panels.choice_count()
                + if query.is_empty() {
                    0
                } else {
                    app.catalog
                        .templates
                        .iter()
                        .filter(|template| !crate::app::commands::reserved_name(&template.name))
                        .count()
                };
            let rows: Vec<Row> = matched
                .into_iter()
                .map(|(name, args, description)| {
                    let badge = match (app.current_value(&name), command_hotkey(&name)) {
                        (Some(val), Some(key)) => format!("● {val} · {key}"),
                        (Some(val), None) => format!("● {val}"),
                        (None, Some(key)) => key.to_owned(),
                        (None, None) => String::new(),
                    };
                    Row::new(format!("/{name}"), description)
                        .args(args)
                        .badge(badge)
                })
                .collect();
            let status = if rows.len() == total {
                plural(total as u64, "command")
            } else {
                format!("{} of {total}", rows.len())
            };
            let mut sheet = Sheet::new("Commands")
                .kind(Kind::Column)
                .max_rows(COMPLETION_ROWS)
                .status(status)
                .footer(vec![
                    FooterItem::key("↑↓", "select"),
                    FooterItem::key("tab", "complete"),
                    FooterItem::key("enter", "run"),
                    FooterItem::key("pgup/pgdn", "page"),
                    FooterItem::key("esc", "close"),
                ]);
            if rows.is_empty() {
                sheet = sheet.notes(vec![Line::styled(
                    if crate::app::commands::extension(app.composer.text()).is_some() {
                        "  No matching extension command · // sends as text"
                    } else {
                        "  No matching command · enter sends as prompt"
                    },
                    styles.dim(),
                )]);
            } else {
                sheet = sheet.rows(rows).selected(Some(*selected));
            }
            Some(sheet)
        }
        Overlay::Files(browser) => {
            let selected = browser.list.selected;
            let matching = browser.rows();
            let total = matching.len();
            let first = crate::app::filter_list::window(selected, total, COMPLETION_ROWS).start;
            // A directory is wider than a file label; keep this column stable
            // while scrolling without allocating off-screen rows.
            let kind_width = if browser.rows().next().is_some_and(|entry| !entry.is_file) {
                6
            } else {
                4
            };
            let rows: Vec<Row> = matching
                .skip(first)
                .take(COMPLETION_ROWS)
                .map(|entry| {
                    let (label, kind_label, kind_tone) = if entry.is_file {
                        (entry.name.clone(), "file", Tone::Faint)
                    } else {
                        (format!("{}/", entry.name), "folder", Tone::Dim)
                    };
                    Row::new(label, "").cells(vec![Cell::new(kind_label, kind_tone)])
                })
                .collect();
            let status = if browser.pending.is_some() {
                "Loading…".into()
            } else {
                plural(total as u64, "item")
            };
            let dir_display = crate::app::workspace::display_path(&browser.directory);
            let mut footer = vec![
                FooterItem::key("↑↓", "select"),
                FooterItem::key("enter/tab", "open or insert"),
            ];
            if !browser.list.filter.is_empty() {
                footer.push(FooterItem::key("ctrl+u", "clear"));
            }
            footer.push(FooterItem::key("esc", "close"));

            let mut sheet = Sheet::new("Files")
                .columns(vec![ColumnSpec::right(kind_width, kind_width, 32, 3)])
                .max_rows(COMPLETION_ROWS)
                .status(status)
                .filter_bar(FilterBar::filter(&browser.list.filter, true))
                .body(vec![Line::from(vec![
                    Span::styled("  Dir ", styles.meta()),
                    Span::styled(elide_path_left(&dir_display, 72), styles.dim()),
                ])])
                .footer(footer);
            let note = if let Some(error) = &browser.error {
                Some((error.as_str(), styles.failure()))
            } else if Path::new(&browser.list.filter).is_absolute() {
                Some(("Enter to open this path", styles.dim()))
            } else if total == 0 && browser.pending.is_none() {
                Some((
                    "No matching entries · type an absolute path to jump",
                    styles.dim(),
                ))
            } else {
                None
            };
            if let Some((note, style)) = note {
                sheet = sheet.notes(vec![Line::styled(
                    format!("  {}", crate::wrap::sanitize(note)),
                    style,
                )]);
            }
            Some(
                sheet
                    .windowed_rows(rows, first, total)
                    .selected((total > 0).then_some(selected)),
            )
        }
        _ => None,
    }
}
