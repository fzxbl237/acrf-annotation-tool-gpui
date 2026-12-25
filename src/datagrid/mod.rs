//! Annotation grid module: columns, layout, state machine, palette, commands,
//! input handling, popups, and GPUI view rendering.

mod columns;
mod commands;
mod input;
mod layout;
mod palette;
mod popups;
mod state;
mod view;

pub use columns::{CellVal, ColKey, ColKind, Column, WidthSpec, cell_error, default_columns, row_error};
pub use layout::{GridLayout, Region};
pub use state::{
    ActivePopup, AdjustDialog, AdjustOp, ComboPopup, ContextMenu, DragSelect, EditSession,
    FilterMatchMode, FilterPopup, GridState, ResizeState, ScrollbarDrag, ScrubState,
    SuggestionItem,
};
pub use view::{GridEvent, GridView};

pub const ROW_HEIGHT: f64 = 32.;
pub const HEADER_HEIGHT: f64 = 34.;
pub const SEARCH_BAR_HEIGHT: f64 = 38.;
pub const STATUS_BAR_HEIGHT: f64 = 26.;
