use minicore_host_core::{ModelDescription, SessionSummary};
use minicore_host_protocol::{SessionOrigin, Timestamp};
use ratatui::text::Line;
use serde_json::json;

use super::approval::{Subject, approval_sheet, find_sheet};
use super::inbox::inbox_sheet;
use super::pickers::{agents_sheet, models_sheet, provider};
use super::{
    COMPLETION_ROWS, completion_sheet, model_details, relative_age, session_display_label,
};
use crate::app::overlay::session_label;
use crate::app::{Overlay, overlay};
use crate::ui::blocks::plural;
use crate::ui::panel::{FooterItem, Sheet, Tone};
use crate::ui::theme::{Palette, Styles};

fn styles() -> Styles {
    Styles::of(Palette::dark())
}

fn text(line: &Line) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

#[test]
fn the_slash_palette_builds_a_compact_sheet_with_hotkeys_and_empty_note() {
    let mut app = crate::ui::snapshots::app();
    app.composer.set_text("/tas");
    app.overlay = Overlay::Palette { selected: 0 };
    let sheet = completion_sheet(&app, styles()).expect("palette sheet");
    assert_eq!(sheet.title, "Commands");
    assert_eq!(sheet.max_rows, COMPLETION_ROWS);
    assert!(
        sheet
            .rows
            .iter()
            .any(|row| row.label == "/tasks" && row.badge == "ctrl+b")
    );

    app.composer.set_text("/zzzz-no-such-cmd");
    let empty = completion_sheet(&app, styles()).expect("empty palette sheet");
    assert!(empty.rows.is_empty());
    assert!(
        empty
            .notes
            .iter()
            .map(text)
            .any(|row| row.contains("No matching command"))
    );
}

fn info() -> SessionSummary {
    let fixture = crate::ui::snapshots::app();
    let mut info = crate::ui::snapshots::catalog(fixture.resident.current().unwrap());
    info.id = "1acdef0123456789abcd".parse().unwrap();
    info.title = Some("Fix the parser".into());
    info.workspace = None;
    info.last_activity_at = stamp("2026-01-02T03:04:05.006Z");
    info
}

fn stamp(value: &str) -> Timestamp {
    serde_json::from_value(json!(value)).unwrap()
}

const NO_SUBJECT: Subject<'static> = Subject {
    tool: "",
    detail: "",
    input: None,
};

fn body_text(sheet: &Sheet) -> Vec<String> {
    sheet.body.iter().map(text).collect()
}

#[test]
fn the_approval_sheet_offers_allow_then_deny_with_their_keys() {
    let options = vec!["Allow once".to_owned(), "Deny".to_owned()];
    let sheet = approval_sheet("Write src/main.rs?", &NO_SUBJECT, &options, 0, styles());
    assert_eq!(sheet.title, "Approval");
    assert!(
        sheet.footer.contains(&FooterItem::key("y", "allow"))
            && sheet.footer.contains(&FooterItem::key("n", "deny"))
    );
    assert_eq!(sheet.rows[0].label, "Allow once");
    assert_eq!(sheet.rows[0].detail, "y");
    assert_eq!(sheet.rows[0].tone, Tone::Success);
    assert_eq!(sheet.rows[1].detail, "n");
    assert_eq!(sheet.rows[1].tone, Tone::Failure);
    assert_eq!(sheet.selected, Some(0));
}

#[test]
fn the_approval_sheet_wraps_the_prompt_and_shows_the_tool_detail() {
    let options = vec!["Allow once".to_owned()];
    let sheet = approval_sheet(
        "The agent wants to write a file that already exists and will be replaced entirely",
        &Subject {
            tool: "write",
            detail: "src/main.rs",
            input: None,
        },
        &options,
        0,
        styles(),
    );
    let body = body_text(&sheet);
    assert!(body.len() >= 3, "the prompt wraps: {body:?}");
    assert_eq!(body.last().unwrap(), "write  src/main.rs");
}

/// An approval says what would run: the command or the content, bounded.
#[test]
fn the_approval_sheet_previews_the_input_it_would_run() {
    let options = vec!["Allow once".to_owned(), "Deny".to_owned()];
    let input = (1..=9)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let sheet = approval_sheet(
        "Allow tool `write` for this call?",
        &Subject {
            tool: "write",
            detail: "notes.txt",
            input: Some(&input),
        },
        &options,
        0,
        styles(),
    );
    let body = body_text(&sheet);
    assert_eq!(body[1], "write  notes.txt");
    assert_eq!(body[2], "  line 1");
    assert_eq!(body[7], "  line 6");
    assert_eq!(body[8], "  … 3 more lines");
    assert_eq!(body.len(), 9);
}

#[test]
fn the_find_bar_shows_the_query_and_the_match_position() {
    let sheet = find_sheet("", 0, 0);
    assert_eq!(sheet.title, "Find");
    assert_eq!(sheet.status.as_deref(), Some("no matches"));
    assert_eq!(
        sheet.filter_bar.as_ref().map(|f| f.query.as_str()),
        Some("")
    );
    let sheet = find_sheet("parser", 5, 2);
    assert_eq!(sheet.title, "Find");
    assert_eq!(
        sheet.filter_bar.as_ref().map(|f| f.query.as_str()),
        Some("parser")
    );
    assert_eq!(sheet.status.as_deref(), Some("3 of 5"));
}

#[test]
fn session_labels_use_titles_then_user_previews_then_ids() {
    let mut info = info();
    info.first_user_preview = Some("Investigate network latency".into());
    assert_eq!(session_label(&info), "Fix the parser");
    let matches = |info: &SessionSummary, text: &str| {
        !overlay::matching_sessions(std::slice::from_ref(info), text).is_empty()
    };
    assert!(matches(&info, "fix parser"));
    assert!(matches(&info, "network latency"));
    assert!(matches(&info, "1acdef"));
    assert!(matches(&info, info.id.as_str()));
    assert_eq!(session_display_label(&info), "Fix the parser");
    info.origin = SessionOrigin::Automation {
        automation_id: "scheduler".parse().unwrap(),
    };
    assert!(matches(&info, "scheduler"));
    assert_eq!(
        session_display_label(&info),
        "[auto:scheduler] Fix the parser"
    );
    assert_eq!(session_label(&info), "Fix the parser");
    info.origin = SessionOrigin::Agent {};
    assert_eq!(session_display_label(&info), "[agent] Fix the parser");
    assert!(!matches(&info, "scheduler"));
    info.title = Some("  ".into());
    assert_eq!(session_label(&info), "Investigate network latency");
    info.first_user_preview = None;
    assert_eq!(session_label(&info), "1acdef");
}

#[test]
fn ages_cover_every_unit() {
    let stamp = stamp("2026-01-02T03:04:05Z");
    let base = super::super::blocks::timestamp(stamp).as_second();
    let age = |seconds| relative_age(stamp, base + seconds);
    assert_eq!(age(-60), "0m");
    assert_eq!(age(0), "0m");
    assert_eq!(age(59), "0m");
    assert_eq!(age(60), "1m");
    assert_eq!(age(600), "10m");
    assert_eq!(age(3599), "59m");
    assert_eq!(age(3600), "1h");
    assert_eq!(age(172_800), "2d");
    assert_eq!(age(14 * 86_400), "2w");
    assert_eq!(age(100 * 86_400), "3mo");
    assert_eq!(age(800 * 86_400), "2y");
}

#[test]
fn a_model_shows_its_provider_and_declared_window() {
    let model: ModelDescription = serde_json::from_value(json!({
        "model":"cus-oai/gpt-6-luna","provider":"cus-oai","context_window":400_000,"supported_reasoning":["low"],"supports_tools":true,"supports_web_search":true
    })).unwrap();
    assert_eq!(provider(&model), Some("cus-oai"));
    assert_eq!(model_details(&model), "cus-oai/gpt-6-luna · 400k context");
    let bare: ModelDescription = serde_json::from_value(json!({"model":"x","provider":"","context_window":32000,"supported_reasoning":[],"supports_tools":true,"supports_web_search":true})).unwrap();
    assert_eq!(provider(&bare), None);
    assert_eq!(model_details(&bare), "x · 32k context");
}

#[test]
fn plural_handles_consonant_y_nouns() {
    assert_eq!(plural(1, "directory"), "1 directory");
    assert_eq!(plural(6, "directory"), "6 directories");
    assert_eq!(plural(0, "entry"), "0 entries");
    assert_eq!(plural(2, "key"), "2 keys");
}

#[test]
fn inbox_empty_hides_row_actions_and_confirm_uses_prompt_item() {
    let mut app = crate::ui::snapshots::app();
    let empty = inbox_sheet(
        &app,
        &crate::app::inbox::InboxTab::All,
        None,
        "",
        false,
        0,
        None,
        styles(),
    );
    assert!(empty.rows.is_empty());
    assert_eq!(empty.tabs.len(), 3);
    assert!(empty.filter_bar.is_some());
    assert!(!empty.footer.contains(&FooterItem::key("e", "edit")));
    assert!(!empty.footer.contains(&FooterItem::key("d", "remove")));
    assert!(!empty.footer.contains(&FooterItem::key("enter", "jump")));
    assert!(empty.footer.contains(&FooterItem::key("esc", "close")));

    crate::ui::snapshots::queue(
        &mut app,
        &[("queued", minicore_host_protocol::MessageMode::Steer)],
    );
    let key = crate::app::inbox::collect_items(&app, None)[0].key();
    let confirming = inbox_sheet(
        &app,
        &crate::app::inbox::InboxTab::All,
        None,
        "",
        false,
        0,
        Some(&key),
        styles(),
    );
    assert!(matches!(
        confirming.footer.first(),
        Some(FooterItem::Prompt { text, tone: Tone::Failure }) if text.contains("Remove")
    ));
}

#[test]
fn models_and_agents_sheets_populate_structured_columns() {
    let mut app = crate::ui::snapshots::app();
    app.catalog.agents[0].role = "Lead Engineer".into();
    let agents = agents_sheet(&app, "", 0, styles());
    assert_eq!(agents.title, "Agents");
    assert_eq!(agents.rows[0].cells[0].text, "Lead Engineer");
    assert_eq!(agents.rows[0].cells[1].text, "active");
    assert_eq!(agents.rows[0].cells[1].glyph, Some(("● ", Tone::Success)));

    let model: ModelDescription = serde_json::from_value(json!({
        "model":"luna/gpt-6-luna","provider":"luna","context_window":372_000,"supported_reasoning":["auto","high"],"supports_tools":true,"supports_web_search":true,"web_search":"live"
    })).unwrap();
    app.catalog.models.push(model);
    assert!(app.selectable_models().is_empty());
    app.catalog
        .providers
        .push(crate::testing::http_provider("luna"));
    let models = models_sheet(&app, "", 0, styles());
    assert_eq!(models.title, "Models");
    assert_eq!(models.rows[0].cells[0].text, "luna");
    assert_eq!(models.rows[0].cells[1].text, "372k ctx");
    assert_eq!(models.rows[0].cells[2].text, "reasoning · web");
}
