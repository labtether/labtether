//! Lists of any length. Only the rows in view are built, so a list of ten thousand scrolls as
//! smoothly as one of ten.

use std::cell::Cell;
use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, IntoElement, ListAlignment, ListSizingBehavior, ListState,
    ParentElement, Styled, div, list, px, uniform_list,
};
use labtether_ui_kit::sheet;
use labtether_ui_state::Rows;

use super::{PageView, Ui};
use crate::DesktopShell;
use crate::clock::Clock;

/// How far beyond the edge rows of different heights are built ahead.
const OVERDRAW: f32 = 200.0;
/// Shorter lists are built whole, in a sheet that is only as high as its rows.
const WHOLE_UP_TO: usize = 30;

/// Draws one row of the page.
pub(super) type Row = fn(&Ui, usize, &Context<DesktopShell>) -> Option<AnyElement>;

/// A list of `count` rows that are all equally high, with an optional line of headings that
/// stays in place.
pub(super) fn equal_rows(
    id: &'static str,
    count: usize,
    headings: Option<Div>,
    row: impl Fn(&Ui, usize, &Context<DesktopShell>) -> Option<AnyElement> + 'static,
    cx: &Context<DesktopShell>,
) -> PageView {
    let clock = Clock::system();
    let build = move |shell: &mut DesktopShell,
                      range: Range<usize>,
                      _: &mut gpui::Window,
                      cx: &mut Context<DesktopShell>| {
        let ui = shell.ui(&clock);
        range
            .map(|index| div().w_full().children(row(&ui, index, cx)))
            .collect::<Vec<_>>()
    };
    let mut rows = uniform_list(id, count, cx.processor(build))
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .w_full()
        .min_h(px(0.0))
        .flex_shrink_1();
    // A sideways move belongs to the view in a narrow window.
    rows.style().restrict_scroll_to_axis = Some(true);
    PageView::filling(
        sheet()
            .flex_shrink_1()
            .min_h(px(0.0))
            .children(headings)
            .child(rows),
    )
}

/// Remembers which row is on top of a list of [`different_rows`], and how high its rows are.
pub(crate) struct LongList {
    state: ListState,
    revision: Cell<u64>,
}

impl LongList {
    pub(crate) fn new() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            revision: Cell::new(0),
        }
    }

    /// Measures again when the rows changed. The place in the list stays.
    fn follow<T, F>(&self, rows: &Rows<T, F>) {
        if self.revision.replace(rows.revision()) != rows.revision() {
            let top = self.state.logical_scroll_top();
            let old = self.state.item_count();
            self.state.splice(0..old, rows.shown_count());
            self.state.scroll_to(top);
        }
    }
}

/// A list of rows that differ in height, such as text that wraps.
pub(super) fn different_rows<T, F>(
    ui: &Ui,
    place: &LongList,
    rows: &Rows<T, F>,
    row: Row,
    cx: &Context<DesktopShell>,
) -> PageView {
    if rows.shown_count() <= WHOLE_UP_TO {
        let rows = (0..rows.shown_count()).filter_map(|index| row(ui, index, cx));
        return PageView::new(sheet().children(rows));
    }
    place.follow(rows);
    let clock = ui.clock.clone();
    let build = move |shell: &mut DesktopShell,
                      index: usize,
                      _: &mut gpui::Window,
                      cx: &mut Context<DesktopShell>| {
        let ui = shell.ui(&clock);
        div()
            .w_full()
            .children(row(&ui, index, cx))
            .into_any_element()
    };
    let rows = list(place.state.clone(), cx.processor(build))
        .w_full()
        .flex_1();
    PageView::filling(sheet().flex_1().min_h(px(0.0)).child(rows))
}
