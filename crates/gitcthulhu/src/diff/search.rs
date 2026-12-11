//! Text search in the shown diff: the search bar, the matcher and the match highlighting data.
//!
//! The search runs over the lines the diff shows (the whole file with "View the complete file", the hunks
//! otherwise), case-insensitively, in the display texts (`DiffDoc::texts`), so every match can be drawn where it is
//! found. Unified mode searches every line; split mode searches one side: the old (left) or the new (right) version.
//! The side is the panel the search was opened from (the half of the diff pressed last), the new version when the
//! diff did not have the focus. Navigation wraps around and scrolls; the bar registers
//! `CloseableView::DiffSearch`, so Escape closes it.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, Hsla, InteractiveElement as _,
    ListOffset, ParentElement as _, Pixels, Point, SharedString, Styled as _, Subscription, Task,
    Window, div, px,
};
use smallvec::SmallVec;

use super::model::{DiffDoc, DiffMode, DiffRow};
use super::selection::SelSide;
use super::{DiffView, ids};
use crate::metrics::dp;
use crate::tab::ui::{CloseableView, RepoUiEvent};
use crate::theme::{ActiveTokens as _, Tokens};
use crate::widgets::{CheckboxText, SearchBar, SearchBarIds};

gpui_kit::actions!(
    gitcthulhu_diff,
    [
        /// Next search match (Enter in the search field).
        DiffSearchNext,
        /// Previous search match (Shift+Enter in the search field).
        DiffSearchPrev,
    ]
);

/// Key context of the diff's search bar.
pub const DIFF_SEARCH_CONTEXT: &str = "DiffSearch";

/// Rows kept above a match that navigation scrolls to.
const SCROLL_CONTEXT_ROWS: usize = 3;

/// The element ids of the diff's search bar.
const SEARCH_BAR_IDS: SearchBarIds = SearchBarIds {
    bar: ids::SEARCH_BAR,
    field: ids::SEARCH_FIELD,
    counter: ids::SEARCH_COUNTER,
    prev: ids::SEARCH_PREV,
    next: ids::SEARCH_NEXT,
    close: ids::SEARCH_CLOSE,
};

/// One match: a byte range in the display text of a line, on a row of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    /// Index into `DiffDoc::rows`.
    pub row: usize,
    /// Index into `TextDiff::lines` (and `DiffDoc::texts`).
    pub line: u32,
    /// Byte range in `DiffDoc::texts[line]`, on char boundaries.
    pub range: Range<u32>,
}

/// The search state of a diff view.
pub struct DiffSearch {
    /// The bar is shown.
    pub(super) open: bool,
    /// The searched column: `Unified` in unified mode, `Old` or `New` in split mode.
    side: SelSide,
    input: Option<Entity<InputState>>,
    /// The typed text, kept while the bar is closed and restored when it opens again.
    query: SharedString,
    /// Highlight every match, not only the current one.
    highlight_all: bool,
    /// The matches of `query` in the shown document, by row and offset.
    matches: Vec<SearchMatch>,
    /// 1-based index of the current match; 0 when there is none.
    index: usize,
    /// The scan of the typed query, waiting for the debounce pause to pass without another keystroke.
    debounce: Option<Task<()>>,
    /// Counts the typed queries: a pending scan applies only while it is still the latest one.
    generation: u64,
    _input: Option<Subscription>,
}

impl Default for DiffSearch {
    fn default() -> Self {
        Self {
            open: false,
            side: SelSide::New,
            input: None,
            query: SharedString::default(),
            highlight_all: false,
            matches: Vec::new(),
            index: 0,
            debounce: None,
            generation: 0,
            _input: None,
        }
    }
}

impl DiffSearch {
    /// Whether the bar is shown.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The searched column.
    pub fn side(&self) -> SelSide {
        self.side
    }

    /// The matches of the current query.
    pub fn matches(&self) -> &[SearchMatch] {
        &self.matches
    }

    /// 1-based index of the current match (0 when there is none).
    pub fn index(&self) -> usize {
        self.index
    }

    /// Whether every match is highlighted.
    pub fn highlight_all(&self) -> bool {
        self.highlight_all
    }

    /// The search backgrounds of row `row`'s text cell of `side`: the current match, and with "Highlight all" the
    /// other matches. Empty unless the bar is open and searches that column.
    pub(super) fn row_highlights(
        &self,
        row: usize,
        side: SelSide,
        tokens: &Tokens,
    ) -> SmallVec<[(Range<u32>, Hsla); 2]> {
        let mut out = SmallVec::new();
        if !self.open || side != self.side || self.matches.is_empty() {
            return out;
        }
        let first = self.matches.partition_point(|m| m.row < row);
        for (i, m) in self.matches.iter().enumerate().skip(first) {
            if m.row != row {
                break;
            }
            if i + 1 == self.index {
                out.push((m.range.clone(), tokens.search_match_current()));
            } else if self.highlight_all {
                out.push((m.range.clone(), tokens.search_match()));
            }
        }
        out
    }
}

/// The column searched in a document of `mode` for the requested split side (`Unified` asks for the default, the
/// new version).
pub fn side_for(mode: DiffMode, requested: SelSide) -> SelSide {
    match (mode, requested) {
        (DiffMode::Unified, _) => SelSide::Unified,
        (DiffMode::Split, SelSide::Unified) => SelSide::New,
        (DiffMode::Split, side) => side,
    }
}

/// The matches of `query` (case-insensitive, non-overlapping) in the lines of `doc` shown in column `side`, by row
/// and offset; empty for an empty query. Hunk headers and fillers are not searched.
pub fn find_matches(doc: &DiffDoc, side: SelSide, query: &str) -> Vec<SearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = Needle::new(query);
    let mut out = Vec::new();
    for (row, r) in doc.rows.iter().enumerate() {
        let line = match (*r, side) {
            (DiffRow::Line { line }, SelSide::Unified) => line,
            (
                DiffRow::Pair {
                    left: Some(line), ..
                },
                SelSide::Old,
            )
            | (
                DiffRow::Pair {
                    right: Some(line), ..
                },
                SelSide::New,
            ) => line,
            _ => continue,
        };
        let Some(text) = doc.texts.get(line as usize) else {
            continue;
        };
        needle.find_all(text, |range| {
            out.push(SearchMatch {
                row,
                line,
                range: range.start as u32..range.end as u32,
            })
        });
    }
    out
}

/// A lowercased query.
enum Needle {
    /// ASCII only: matched byte by byte (a match can then only cover ASCII bytes, so it ends on char boundaries).
    Ascii(Vec<u8>),
    /// Lowercased chars, matched char by char.
    Chars(Vec<char>),
}

impl Needle {
    fn new(query: &str) -> Self {
        if query.is_ascii() {
            Self::Ascii(query.bytes().map(|b| b.to_ascii_lowercase()).collect())
        } else {
            Self::Chars(query.chars().flat_map(char::to_lowercase).collect())
        }
    }

    /// Calls `found` for every non-overlapping match in `hay`, left to right.
    fn find_all(&self, hay: &str, mut found: impl FnMut(Range<usize>)) {
        match self {
            Self::Ascii(needle) => {
                let bytes = hay.as_bytes();
                let n = needle.len();
                let mut i = 0;
                while i + n <= bytes.len() {
                    if bytes[i..i + n].eq_ignore_ascii_case(needle) {
                        found(i..i + n);
                        i += n;
                    } else {
                        i += 1;
                    }
                }
            }
            Self::Chars(needle) => {
                let mut i = 0;
                while i < hay.len() {
                    match match_chars_at(hay, i, needle) {
                        Some(end) => {
                            found(i..end);
                            i = end;
                        }
                        None => i += hay[i..].chars().next().map_or(1, char::len_utf8),
                    }
                }
            }
        }
    }
}

/// The end of a case-insensitive match of `needle` (lowercased chars, not empty) starting at byte `start` of `hay`,
/// if the lowercased chars of `hay` from there begin with exactly the needle (ending on a char boundary).
fn match_chars_at(hay: &str, start: usize, needle: &[char]) -> Option<usize> {
    let mut k = 0;
    for (offset, ch) in hay[start..].char_indices() {
        if k == needle.len() {
            return Some(start + offset);
        }
        for lower in ch.to_lowercase() {
            if needle.get(k) != Some(&lower) {
                return None;
            }
            k += 1;
        }
    }
    (k == needle.len()).then_some(hay.len())
}

/// The next 1-based match index `delta` steps from `index`, wrapping around; from no match (0) forward is the first
/// and backward the last. 0 when there are no matches.
pub fn step_wrapping(index: usize, total: usize, delta: isize) -> usize {
    if total == 0 {
        return 0;
    }
    if index == 0 {
        return if delta >= 0 { 1 } else { total };
    }
    let next = (index as isize - 1 + delta).rem_euclid(total as isize);
    next as usize + 1
}

impl DiffView {
    /// The search state.
    pub fn search(&self) -> &DiffSearch {
        &self.search
    }

    /// The document the search can run on: a loaded text diff.
    fn searchable_doc(&self) -> Option<&std::sync::Arc<DiffDoc>> {
        self.loaded
            .as_ref()
            .map(|l| &l.doc)
            .filter(|doc| doc.text().is_some())
    }

    /// `Find` (Ctrl+F) while the diff has the focus: opens the search of the panel pressed last (the new version
    /// when none was). With the search field focused already, the bar keeps its column.
    pub(super) fn on_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_field = self.search.open
            && self
                .search
                .input
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
        let side = if in_field {
            self.search.side
        } else {
            self.active_side.unwrap_or(SelSide::New)
        };
        self.open_search(side, window, cx);
    }

    /// Opens the search bar over column `side` (normalized to the document's mode): restores the last text,
    /// focuses the field with its text selected and registers `CloseableView::DiffSearch`. Does nothing unless a
    /// text diff is shown.
    pub fn open_search(&mut self, side: SelSide, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.searchable_doc().map(|doc| doc.mode) else {
            return;
        };
        let side = side_for(mode, side);
        let input = self.ensure_input(window, cx);
        let was_open = self.search.open;
        let side_changed = self.search.side != side;
        self.search.open = true;
        self.search.side = side;
        let query = self.search.query.clone();
        if input.read(cx).value() != query {
            input.update(cx, |state, cx| state.set_value(query, window, cx));
        }
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        if !was_open {
            self.ctx
                .ui
                .update(cx, |ui, cx| ui.push_view(CloseableView::DiffSearch, cx));
        }
        if !was_open || side_changed {
            self.search.debounce = None;
            self.apply_query(true, cx);
        }
        cx.notify();
    }

    fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.search.input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => this.on_query_changed(cx),
                // A single-line `Input` propagates Enter after emitting `PressEnter`, so the `DiffSearch` bindings
                // (`DiffSearchNext` / `DiffSearchPrev`) navigate; handling `PressEnter` too would move twice.
                InputEvent::PressEnter { .. } => {}
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
            },
        );
        self.search.input = Some(input.clone());
        self.search._input = Some(subscription);
        input
    }

    /// Closes the search bar (its close button) and gives the keyboard back to the diff.
    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search.open {
            return;
        }
        self.hide_search(cx);
        window.focus(&self.focus, cx);
    }

    /// Closes the search bar without moving the focus.
    pub(super) fn hide_search(&mut self, cx: &mut Context<Self>) {
        if !self.search.open {
            return;
        }
        self.search.open = false;
        self.search.debounce = None;
        self.search.matches = Vec::new();
        self.search.index = 0;
        self.ctx.ui.update(cx, |ui, cx| {
            if ui.views.contains(CloseableView::DiffSearch) {
                ui.views.remove(CloseableView::DiffSearch);
                cx.emit(RepoUiEvent::ViewStackChanged);
                cx.notify();
            }
        });
        cx.notify();
    }

    /// The view stack changed: Escape may have closed the search.
    pub(super) fn on_view_stack_changed(&mut self, cx: &mut Context<Self>) {
        if self.search.open
            && !self
                .ctx
                .ui
                .read(cx)
                .views
                .contains(CloseableView::DiffSearch)
        {
            self.search.open = false;
            self.search.debounce = None;
            self.search.matches = Vec::new();
            self.search.index = 0;
            cx.notify();
        }
    }

    /// A document was installed (new target, reload, mode switch): the search follows its mode and rows. `jump`:
    /// another file, go to its first match. A document without text closes the bar.
    pub(super) fn refresh_search(&mut self, jump: bool, cx: &mut Context<Self>) {
        if !self.search.open {
            return;
        }
        let Some(mode) = self.searchable_doc().map(|doc| doc.mode) else {
            self.hide_search(cx);
            return;
        };
        let requested = match self.search.side {
            SelSide::Unified => self.active_side.unwrap_or(SelSide::New),
            side => side,
        };
        self.search.side = side_for(mode, requested);
        if self.search.debounce.is_none() {
            self.apply_query(jump, cx);
        }
    }

    fn on_query_changed(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.search.input else {
            return;
        };
        let query = input.read(cx).value();
        if query == self.search.query {
            return;
        }
        self.search.query = query.clone();
        self.search.generation += 1;
        if query.is_empty() {
            // Clearing the matches is cheap: no pause.
            self.search.debounce = None;
            self.apply_query(true, cx);
            return;
        }
        let generation = self.search.generation;
        // Replacing the task drops (cancels) the scan of the previous keystroke.
        self.search.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::log_view::search::QUERY_DEBOUNCE)
                .await;
            this.update(cx, |this: &mut Self, cx| {
                if this.search.generation != generation || !this.search.open {
                    return;
                }
                this.search.debounce = None;
                this.apply_query(true, cx);
            })
            .ok();
        }));
    }

    /// Recomputes the matches of the query; `jump` makes the first match current and scrolls to it, otherwise the
    /// current index is kept (clamped).
    fn apply_query(&mut self, jump: bool, cx: &mut Context<Self>) {
        let matches = match self.searchable_doc() {
            Some(doc) if self.search.open => {
                find_matches(doc, self.search.side, &self.search.query)
            }
            _ => Vec::new(),
        };
        self.search.index = if matches.is_empty() {
            0
        } else if jump {
            1
        } else {
            self.search.index.clamp(1, matches.len())
        };
        self.search.matches = matches;
        if jump {
            self.scroll_to_match(cx);
        }
        cx.notify();
    }

    /// Moves to the previous (`-1`) or next (`1`) match, wrapping around, and scrolls to it.
    pub fn navigate_search(&mut self, delta: isize, cx: &mut Context<Self>) {
        // Enter right after typing steps through the typed query's matches, not the previous query's.
        if self.search.debounce.take().is_some() {
            self.apply_query(true, cx);
        }
        self.search.index = step_wrapping(self.search.index, self.search.matches.len(), delta);
        self.scroll_to_match(cx);
        cx.notify();
    }

    /// Turns "Highlight all" on or off.
    pub fn set_highlight_all(&mut self, on: bool, cx: &mut Context<Self>) {
        self.search.highlight_all = on;
        cx.notify();
    }

    /// Scrolls the current match's row into view (with a few rows above it) unless it is fully visible.
    fn scroll_to_match(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self
            .search
            .index
            .checked_sub(1)
            .and_then(|i| self.search.matches.get(i))
            .map(|m| m.row)
        else {
            return;
        };
        let viewport = self.list.viewport_bounds();
        let visible = self
            .list
            .bounds_for_item(row)
            .is_some_and(|b| b.top() >= viewport.top() && b.bottom() <= viewport.bottom());
        if !visible {
            self.list.scroll_to(ListOffset {
                item_ix: row.saturating_sub(SCROLL_CONTEXT_ROWS),
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// Records the panel a press at `position` (window coordinates) lands on: in split mode, the half of the list
    /// it is in.
    pub(super) fn note_press(&mut self, position: Point<Pixels>) {
        let split = self
            .loaded
            .as_ref()
            .is_some_and(|l| l.doc.mode == DiffMode::Split);
        let viewport = self.list.viewport_bounds();
        if !split || !viewport.contains(&position) {
            return;
        }
        let middle = viewport.left() + viewport.size.width / 2.;
        self.active_side = Some(if position.x < middle {
            SelSide::Old
        } else {
            SelSide::New
        });
    }

    /// The search bar, while it is open over a text diff.
    pub(super) fn render_search_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.search.open || self.searchable_doc().is_none() {
            return None;
        }
        let input = self.search.input.clone()?;
        let label = match self.search.side {
            SelSide::Unified => "Search in file",
            SelSide::Old => "Search in old version",
            SelSide::New => "Search in new version",
        };
        let weak = cx.entity().downgrade();
        let (prev, next, close, toggle) = (weak.clone(), weak.clone(), weak.clone(), weak);
        let highlight_all = self.search.highlight_all;
        let tokens = *cx.tokens();
        let checkbox = div()
            .flex_none()
            .pr(dp(8.))
            .text_color(tokens.on_background)
            .child(
                CheckboxText::new(ids::SEARCH_HIGHLIGHT_ALL, highlight_all, "Highlight all")
                    .on_toggle(move |on, _, cx| {
                        toggle
                            .update(cx, |this, cx| this.set_highlight_all(on, cx))
                            .ok();
                    }),
            );
        let on_next = cx.listener(|this, _: &DiffSearchNext, _, cx| this.navigate_search(1, cx));
        let on_prev = cx.listener(|this, _: &DiffSearchPrev, _, cx| this.navigate_search(-1, cx));
        Some(
            SearchBar::new(
                SEARCH_BAR_IDS,
                input,
                label,
                (self.search.index, self.search.matches.len()),
                Rc::new(move |_, cx| {
                    prev.update(cx, |this, cx| this.navigate_search(-1, cx))
                        .ok();
                }),
                Rc::new(move |_, cx| {
                    next.update(cx, |this, cx| this.navigate_search(1, cx)).ok();
                }),
                Rc::new(move |window, cx| {
                    close
                        .update(cx, |this, cx| this.close_search(window, cx))
                        .ok();
                }),
            )
            .extra(checkbox)
            .build(window, cx, |bar| {
                bar.key_context(DIFF_SEARCH_CONTEXT)
                    .on_action(on_next)
                    .on_action(on_prev)
            }),
        )
    }
}

#[cfg(test)]
mod tests;
