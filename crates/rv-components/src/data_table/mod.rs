//! Layer-2 tabular and collapsible card primitives:
//!
//! - [`KeyValueTable`] — foobar2000-style 2-column key/value table with `bg` / `bg_row_alt` zebra
//!   rows, `bg_sel` / `bg_hover` contrast, `<multiple values>` helper, and [`InlineCellEditState`]
//!   keyboard & inline editing (`F2` / `Enter` / click-selected, `Tab` / `Shift+Tab`, `Escape`).
//! - [`DataTable`] — multi-column table shell with clickable focusable `Role::ColumnHeader`
//!   multi-sort (`1..=3`), sticky header over optional scrollable body, [`TableDensity`],
//!   [`DataTableRow`] contrast precedence, and [`TableSelectionState`] selection helper.
//! - [`CollapsibleCard`] — bordered expandable group card backed by `gpui_kit::base::Collapsible`
//!   with focusable `MonoButton::bare` trigger, `sample_bool` chevron rotation, `sample_presence`
//!   + `MotionReveal` body reveal, `.disabled()`, and `.lazy_rows()`.

pub mod collapsible;
pub mod key_value;
pub mod table;

pub use collapsible::CollapsibleCard;
pub use key_value::{InlineCellEditState, KeyValueTable, KeyValueTableEntry, KeyValueTableRow};
pub use table::{
    ColumnSort, DataTable, DataTableColumn, DataTableRow, SelectionMode, SortDirection,
    TableDensity, TableSelectionState, update_multi_sort,
};

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement, Render,
        Styled, TestAppContext, Window, div, px, rems, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    use super::*;
    use rv_ui_kit::theme::{MonoTheme, apply_theme_to_gpui, metrics};

    struct TableHarness {
        theme: MonoTheme,
        open: Rc<Cell<bool>>,
    }

    impl Render for TableHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let open_cell = self.open.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_12)
                .child(
                    KeyValueTable::new("kv-tbl", theme)
                        .header("kv-hdr", "kv-col-k", "kv-col-v", "Field", "Value")
                        .row(KeyValueTableRow::new("kv-r1", "Title", div().child("Aria")))
                        .section("kv-sec", "Custom")
                        .row(KeyValueTableRow::new("kv-r2", "BPM", div().child("98"))),
                )
                .child(
                    DataTable::new(
                        "dt-tbl",
                        vec![
                            DataTableColumn::flex("c-file", "File"),
                            DataTableColumn::fixed("c-stat", "Status", rems(6.0)).align_end(),
                        ],
                        theme,
                    )
                    .row(div().id("dt-r1").test_support().child("01.flac")),
                )
                .child(
                    CollapsibleCard::new(
                        "cc-1",
                        "cc-1-hdr",
                        "Read-only tools",
                        self.open.get(),
                        theme,
                    )
                    .summary("3 tools")
                    .on_toggle(move |next, _, _| open_cell.set(next))
                    .row(div().id("cc-r1").test_support().child("lookup")),
                )
        }
    }

    #[gpui_kit::test]
    fn key_value_data_table_and_collapsible_card_toggle(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
        let open = Rc::new(Cell::new(true));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(640.), px(520.))),
            |_, cx| {
                cx.new(|_| TableHarness {
                    theme,
                    open: open.clone(),
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("kv-tbl").visible());
            assert!(window.find("dt-tbl").visible());
            assert!(window.find("cc-r1").visible());
            window.click("cc-1-hdr", cx);
            window.render_frame(cx);
        })
        .expect("verify table and collapsible card");
        assert!(!open.get());
    }
}
