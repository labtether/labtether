//! LabTether's shared look: colour tokens, text styles and GPUI components.
//!
//! The colour tokens build without GPUI. Everything that draws needs the `gpui` feature.

mod terminal_colors;
pub mod tokens;

#[cfg(feature = "gpui")]
mod buttons;
#[cfg(feature = "gpui")]
mod chart;
#[cfg(feature = "gpui")]
mod color;
#[cfg(feature = "gpui")]
mod icons;
#[cfg(feature = "gpui")]
mod layout;
#[cfg(feature = "gpui")]
mod logos;
#[cfg(feature = "gpui")]
mod overlay;
#[cfg(feature = "gpui")]
mod picture;
#[cfg(feature = "gpui")]
mod qr;
#[cfg(feature = "gpui")]
mod ready;
#[cfg(feature = "gpui")]
mod row_menu;
#[cfg(feature = "gpui")]
mod segmented;
#[cfg(feature = "gpui")]
mod status;
#[cfg(feature = "gpui")]
mod text;
#[cfg(feature = "gpui")]
mod text_input;

pub use terminal_colors::terminal_color;
pub use tokens::{DARK, LIGHT, Palette, Rgb, Tint, theme, use_light_theme};

#[cfg(feature = "gpui")]
pub use buttons::{
    ButtonKind, button, danger_button, focus_ring, icon_button, link, primary_button, quiet_button,
    quiet_link, secondary_button, small,
};
#[cfg(feature = "gpui")]
pub use chart::{LineChart, chart_card, line_chart};
#[cfg(feature = "gpui")]
pub use color::{Paint, solid};
#[cfg(feature = "gpui")]
pub use icons::{Icon, IconAssets, icon};
#[cfg(feature = "gpui")]
pub use layout::{
    chip, clickable, detail_panel, empty_state, key_value, list_row, note, page_title, section,
    section_title, sheet, tall_row, two_lines,
};
#[cfg(feature = "gpui")]
pub use logos::service_logo;
#[cfg(feature = "gpui")]
pub use overlay::{dialog, dialog_footer, field_label, scrim, toast};
#[cfg(feature = "gpui")]
pub use picture::{icon_tile, meter, open_tile, tile};
#[cfg(feature = "gpui")]
pub use qr::qr_code;
#[cfg(feature = "gpui")]
pub use ready::ready;
#[cfg(feature = "gpui")]
pub use row_menu::{RowMenu, bind_menu_keys};
#[cfg(feature = "gpui")]
pub use segmented::{segment, segments, tab, tabs};
#[cfg(feature = "gpui")]
pub use status::{Tone, status, status_dot};
#[cfg(feature = "gpui")]
pub use text::{MONO_FONT, TextStyles, resolve_ui_font, ui_font};
#[cfg(feature = "gpui")]
pub use text_input::{TextInput, TextInputEvent, bind_text_input_keys, select_focused_text};
