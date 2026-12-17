use super::*;
use crate::app::selection::Point;

#[test]
fn ctrl_link_requires_a_matching_left_release_without_drag() {
    let href = "https://example.org/path";
    let press = Press {
        cell: (7, 3),
        point: Point { col: 6, row: 1 },
        at: tokio::time::Instant::now(),
        clicks: 1,
        word: None,
        is_view: false,
        link: Some(href.into()),
    };
    let up = MouseEvent {
        column: 7,
        row: 3,
        kind: MouseEventKind::Up(MouseButton::Left),
        modifiers: KeyModifiers::CONTROL,
    };
    for event in [
        MouseEvent { column: 8, ..up },
        MouseEvent {
            modifiers: KeyModifiers::NONE,
            ..up
        },
        MouseEvent {
            modifiers: KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ..up
        },
        MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Right),
            ..up
        },
        MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            ..up
        },
    ] {
        let mut held = press.clone();
        assert!(held.release_link(event).is_none());
        assert!(held.release_link(up).is_none());
    }
    let mut held = press;
    assert_eq!(held.release_link(up).as_deref(), Some(href));
    assert!(held.release_link(up).is_none());
}
