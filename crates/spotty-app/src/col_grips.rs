//! Wider grips on the column borders of the results header.
//!
//! The table's own resize handle is a band 4 px to each side of the border,
//! easy to miss. These grips lie over it, wider, and resize the column the
//! same way: the table reads the new widths from its delegate on refresh.

use std::cell::Cell;
use std::rc::Rc;

use gpui::*;
use gpui_component::table::TableState;

use crate::table::ResultsTable;

/// Grab room on each side of a column border.
const GRIP: Pixels = px(6.);
/// The header's height: a small table's row height.
const HEADER_HEIGHT: Pixels = px(30.);

/// The grip being dragged: which column, and how far right of its border
/// the pointer pressed (set when the drag starts).
#[derive(Clone)]
struct ColResize {
    ix: usize,
    grab: Rc<Cell<Pixels>>,
}

struct Invisible;

impl Render for Invisible {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The grips over the header of `table`; place it right after the table,
/// in the same relatively positioned parent, so it is drawn on top.
pub fn render(table: &Entity<TableState<ResultsTable>>, cx: &App) -> impl IntoElement {
    let state = table.read(cx);
    let widths: Vec<Pixels> = (0..).map_while(|ix| state.col_width(ix)).collect();
    let scroll_x = state.horizontal_scroll_handle.offset().x;

    let mut right = px(0.);
    let grips = widths.iter().enumerate().map(|(ix, &width)| {
        right += width;
        div()
            .id(("col-grip", ix))
            .absolute()
            .top_0()
            .h_full()
            .left(right + scroll_x - GRIP)
            .w(GRIP * 2.)
            .occlude()
            .cursor_col_resize()
            .on_drag(ColResize { ix, grab: Rc::new(Cell::new(px(0.))) }, |drag, offset, _, cx| {
                drag.grab.set(offset.x - GRIP);
                cx.new(|_| Invisible)
            })
    });

    let table = table.clone();
    div()
        .id("col-grips")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(HEADER_HEIGHT)
        .overflow_hidden()
        .on_drag_move(move |e: &DragMoveEvent<ColResize>, _, cx| {
            let drag = e.drag(cx).clone();
            table.update(cx, |state, cx| {
                let mut widths: Vec<Pixels> = (0..).map_while(|ix| state.col_width(ix)).collect();
                let Some(&old) = widths.get(drag.ix) else { return };
                let left = widths[..drag.ix].iter().fold(px(0.), |sum, &w| sum + w);
                let scroll_x = state.horizontal_scroll_handle.offset().x;
                let width = e.event.position.x - drag.grab.get() - e.bounds.left() - scroll_x - left;
                if (f32::from(width) - f32::from(old)).abs() < 0.5 {
                    return;
                }
                widths[drag.ix] = width;
                state.delegate_mut().set_column_widths(&widths);
                state.refresh(cx);
                cx.notify();
            });
        })
        .children(grips)
}
