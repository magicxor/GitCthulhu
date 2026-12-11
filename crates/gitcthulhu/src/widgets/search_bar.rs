//! The 56 dp search bar of the log (08 §2.3) and the diff: a filled text field with a floating label, the
//! "index/total" counter, previous / next arrows and a close button as its trailing icons.
//!
//! The caller owns the `InputState` and the navigation; it adds its key context and actions to the bar.

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, SharedString, Stateful, Styled as _, TestSupportExt as _,
    Window, div,
};

use crate::icons::AppIcon;
use crate::metrics::dp;
use crate::metrics::log as m;
use crate::theme::{ActiveTokens as _, TextStyleExt as _};
use crate::widgets::{Handler, IconButton};

/// Element ids of a search bar.
#[derive(Clone, Copy, Debug)]
pub struct SearchBarIds {
    /// The whole bar.
    pub bar: &'static str,
    /// The text field.
    pub field: &'static str,
    /// The "index/total" counter (shown while the query is not empty).
    pub counter: &'static str,
    /// The previous-match arrow.
    pub prev: &'static str,
    /// The next-match arrow.
    pub next: &'static str,
    /// The close button.
    pub close: &'static str,
}

/// A search bar (see the module docs).
pub struct SearchBar {
    ids: SearchBarIds,
    input: Entity<InputState>,
    label: SharedString,
    /// 1-based current match and the match count.
    position: (usize, usize),
    on_prev: Handler,
    on_next: Handler,
    on_close: Handler,
    extra: Vec<AnyElement>,
}

impl SearchBar {
    /// A bar over `input` with the floating `label`; `position` is the 1-based current match and the match count.
    pub fn new(
        ids: SearchBarIds,
        input: Entity<InputState>,
        label: impl Into<SharedString>,
        position: (usize, usize),
        on_prev: Handler,
        on_next: Handler,
        on_close: Handler,
    ) -> Self {
        Self {
            ids,
            input,
            label: label.into(),
            position,
            on_prev,
            on_next,
            on_close,
            extra: Vec::new(),
        }
    }

    /// Adds an element between the field and the counter (for example an option checkbox).
    pub fn extra(mut self, element: impl IntoElement) -> Self {
        self.extra.push(element.into_any_element());
        self
    }

    /// Builds the bar; `decorate` adds the caller's key context and action handlers to it.
    pub fn build(
        self,
        window: &mut Window,
        cx: &mut App,
        decorate: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
    ) -> AnyElement {
        let t = *cx.tokens();
        let input = self.input;
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let query = input.read(cx).value();
        let floating = focused || !query.is_empty();
        let (index, total) = self.position;
        let (on_prev, on_next, on_close) = (self.on_prev, self.on_next, self.on_close);
        let focus_input = input.clone();
        let field = div()
            .id(self.ids.field)
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus_input.update(cx, |state, cx| state.focus(window, cx));
            })
            .child(
                div()
                    .absolute()
                    .top(dp(if floating {
                        m::SEARCH_LABEL_TOP_FLOATING
                    } else {
                        m::SEARCH_LABEL_TOP
                    }))
                    .left(dp(m::SEARCH_FIELD_PAD_H))
                    .when(floating, |label| label.text_tooltip())
                    .when(!floating, |label| label.text_body1())
                    .text_color(if focused {
                        t.primary_variant
                    } else {
                        t.on_background_secondary
                    })
                    .whitespace_nowrap()
                    .child(self.label),
            )
            .child(
                div()
                    .absolute()
                    .left(dp(m::SEARCH_FIELD_PAD_H))
                    .right(dp(m::SEARCH_FIELD_PAD_H))
                    .top(dp(m::SEARCH_INPUT_TOP))
                    .text_body1()
                    .text_color(t.on_background)
                    .child(
                        Input::new(&input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false),
                    ),
            )
            .test_support();
        let bar = div()
            .id(self.ids.bar)
            .flex_none()
            .w_full()
            .h(dp(m::SEARCH_BAR_H))
            .flex()
            .flex_row()
            .items_center()
            .bg(t.background)
            // The whole bar is the filled text field (the arrows and close are its trailing icons), so the
            // indicator line spans the full width (08 §2.3).
            .rounded_t(dp(crate::metrics::RADIUS))
            .border_b(dp(if focused {
                m::SEARCH_INDICATOR_FOCUSED
            } else {
                m::SEARCH_INDICATOR
            }))
            .border_color(if focused {
                t.primary_variant
            } else {
                t.on_background.alpha(0.42)
            })
            .child(field)
            .child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(self.extra)
                    .when(!query.is_empty(), |row| {
                        row.child(
                            div()
                                .id(self.ids.counter)
                                .text_body1()
                                .text_color(t.on_background_secondary)
                                .whitespace_nowrap()
                                .child(format!("{index}/{total}"))
                                .test_support(),
                        )
                    })
                    .child(
                        IconButton::new(self.ids.prev, AppIcon::ArrowUp)
                            .icon_size(m::SEARCH_ICON)
                            .on_click(move |window, cx| on_prev(window, cx)),
                    )
                    .child(
                        IconButton::new(self.ids.next, AppIcon::ExpandMore)
                            .icon_size(m::SEARCH_ICON)
                            .on_click(move |window, cx| on_next(window, cx)),
                    )
                    .child(
                        div().pr(dp(m::SEARCH_CLOSE_PAD_END)).child(
                            IconButton::new(self.ids.close, AppIcon::Close)
                                .icon_size(m::SEARCH_ICON)
                                .on_click(move |window, cx| on_close(window, cx)),
                        ),
                    ),
            );
        decorate(bar).test_support().into_any_element()
    }
}
