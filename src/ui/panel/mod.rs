//! The unified lightweight bottom-sheet & semi-popup engine shared by every
//! selector, confirmation, approval prompt, find bar, conversation tree, and
//! the `/` command and `@` file completion popups.

mod chrome;
mod list;
mod render;
mod sheet;
#[cfg(test)]
mod tests;
mod types;

pub use chrome::{body_lines, elide_path_left, truncate};
pub use render::{render, render_hit};
pub use sheet::Sheet;
pub use types::{
    Align, Cell, ColumnSpec, FilterBar, FooterItem, Kind, Row, SheetHitArea, TabItem, Tone,
};

pub(crate) use chrome::{hint_line_items, title_border};

/// Default maximum list rows shown at once before windowing scrolls.
pub const MAX_ROWS: usize = 10;
/// Cells a row spends on the selection rail/pointer column (`▎ ` / `  `).
const POINTER: usize = 2;
