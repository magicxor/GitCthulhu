//! Text search in the shown diff: the floating search panel, the matcher and the match highlighting data.
//!
//! The search runs over the lines the diff shows (the whole file with "View the complete file", the hunks
//! otherwise), case-insensitively, in the display texts (`DiffDoc::texts`), so every match can be drawn where it is
//! found. Unified mode searches every line; split mode searches one side: the old (left) or the new (right) version.
//! The side is the pane the search was opened from (the half of the diff pressed last), the new version when the
//! diff did not have the focus.
//!
//! The scan is as long as the document (up to 50 MiB and a million lines), so it runs in the background, is
//! cancelled by a newer one and collects at most [`MAX_MATCHES`] matches.
//!
//! The panel floats over the top right corner of the pane it searches, like an editor's find widget. It is an
//! occluding popup: presses on it reach neither the rows behind it nor the diff's root, which would take the
//! keyboard from the field. While it is open the first row keeps free space above it, so a match at the top of the
//! file is not left behind the panel, and navigation never scrolls a match under it: rows wrap, so after scrolling
//! by rows the view checks where the match was painted and scrolls by the rest. Navigation wraps around; the
//! panel registers an Escape entry (`CloseableView::DiffSearch`; `HistoryDiffSearch` for the file history's diff),
//! so Escape closes it.

use std::ops::Range;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, BoxShadow, Context, Entity, Focusable as _, Hsla,
    InteractiveElement as _, IntoElement, ListOffset, MouseButton, ParentElement as _, Pixels,
    Point, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, point, px,
};
use smallvec::SmallVec;

use super::model::{DiffDoc, DiffMode, DiffRow};
use super::selection::{SelKey, SelSide};
use super::{DiffView, Source, ids};
use crate::backend::CancelToken;
use crate::icons::{AppIcon, icon};
use crate::metrics::{self, diff as m, dp};
use crate::tab::ReadSlot;
use crate::tab::ui::{CloseableView, RepoUiEvent};
use crate::theme::{ActiveTokens as _, TextStyleExt as _, Tokens};
use crate::widgets::TooltipExt as _;
use crate::widgets::field::field_input;

gpui_kit::actions!(
    gitcthulhu_diff,
    [
        /// Next search match (Enter in the search field).
        DiffSearchNext,
        /// Previous search match (Shift+Enter in the search field).
        DiffSearchPrev,
    ]
);

/// Key context of the diff's search panel.
pub const DIFF_SEARCH_CONTEXT: &str = "DiffSearch";

/// Rows kept above a match that navigation scrolls to: together they are higher than the panel, so the match is
/// clear of it.
const SCROLL_CONTEXT_ROWS: usize = 4;

/// The most matches a scan collects. A document may be 50 MiB and a million lines, where a one-letter query has
/// millions of matches; beyond this limit the scan stops, the counter reads "N+" and navigation stays within the
/// collected ones.
pub const MAX_MATCHES: usize = 100_000;

/// Rows a scan walks between two looks at its cancel token.
const CANCEL_CHECK_ROWS: usize = 4096;

/// Frames in which a reveal looks at where the current match was painted and scrolls by the rest (see
/// [`DiffView::settle_reveal`]): it needs two when the match's row was not painted, and a third to see that it is
/// in view; the limit only ends a reveal that cannot settle (a list lower than the panel and a line).
const REVEAL_FRAMES: u8 = 6;

/// The current match is being brought into view.
struct Reveal {
    /// The list was scrolled since its last frame: where the match is now is only known after the next one.
    scrolled: bool,
    /// Frames left to settle.
    frames: u8,
}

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

/// The result of a scan.
#[derive(Debug, Default)]
pub struct Found {
    /// The matches by row and offset, at most [`MAX_MATCHES`].
    pub matches: Vec<SearchMatch>,
    /// The scan stopped at [`MAX_MATCHES`]: the document has more matches.
    pub capped: bool,
}

/// The search state of a diff view.
pub struct DiffSearch {
    /// The panel is shown.
    pub(super) open: bool,
    /// The searched column: `Unified` in unified mode, `Old` or `New` in split mode.
    side: SelSide,
    input: Option<Entity<InputState>>,
    /// The typed text, kept while the panel is closed and restored when it opens again.
    query: SharedString,
    /// Highlight every match, not only the current one.
    highlight_all: bool,
    /// The matches of `query` in the shown document, by row and offset.
    matches: Vec<SearchMatch>,
    /// The document has more matches than the collected [`MAX_MATCHES`].
    capped: bool,
    /// 1-based index of the current match; 0 when there is none.
    index: usize,
    /// The scan of the typed query, waiting for the debounce pause to pass without another keystroke.
    debounce: Option<Task<()>>,
    /// The scan of the document, in the background: it is as long as the document, which may be 50 MiB.
    scan: ReadSlot,
    /// The running scan was asked to make its first match current and scroll to it.
    jump_pending: bool,
    /// Previous / next steps asked for while the scan runs; they are taken when its matches arrive.
    steps_pending: isize,
    /// Navigation scrolled to the current match and the view still checks that it came into view.
    reveal: Option<Reveal>,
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
            capped: false,
            index: 0,
            debounce: None,
            scan: ReadSlot::default(),
            jump_pending: false,
            steps_pending: 0,
            reveal: None,
            generation: 0,
            _input: None,
        }
    }
}

impl DiffSearch {
    /// Whether the panel is shown.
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

    /// Whether the document has more matches than the collected [`MAX_MATCHES`].
    pub fn capped(&self) -> bool {
        self.capped
    }

    /// Whether the matches of the typed query are still to come (its scan waits for the pause or runs).
    pub fn is_scanning(&self) -> bool {
        self.debounce.is_some() || self.scan.is_running()
    }

    /// Whether every match is highlighted.
    pub fn highlight_all(&self) -> bool {
        self.highlight_all
    }

    /// The typed query.
    pub fn query(&self) -> &SharedString {
        &self.query
    }

    /// The search backgrounds of row `row`'s text cell of `side`: the current match, and with "Highlight all" the
    /// other matches. Empty unless the panel is open and searches that column.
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
/// and offset, at most [`MAX_MATCHES`]; none for an empty query. Hunk headers and fillers are not searched.
/// Blocking, as long as the document: views run it in the background. A cancelled scan returns what it has.
pub fn find_matches(doc: &DiffDoc, side: SelSide, query: &str, cancel: &CancelToken) -> Found {
    let mut found = Found::default();
    if query.is_empty() {
        return found;
    }
    let needle = Needle::new(query);
    for (row, r) in doc.rows.iter().enumerate() {
        if row % CANCEL_CHECK_ROWS == 0 && cancel.is_cancelled() {
            break;
        }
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
            found.matches.push(SearchMatch {
                row,
                line,
                range: range.start as u32..range.end as u32,
            })
        });
        // A display line is at most 2,000 bytes, so the overshoot of one line is small.
        if found.matches.len() > MAX_MATCHES {
            found.matches.truncate(MAX_MATCHES);
            found.capped = true;
            break;
        }
    }
    found
}

/// A lowercased query.
struct Needle {
    /// The query in lowercased chars, matched char by char.
    chars: Vec<char>,
    /// An ASCII query in lowercased bytes, for ASCII lines: matched byte by byte.
    ascii: Option<Vec<u8>>,
}

impl Needle {
    fn new(query: &str) -> Self {
        Self {
            chars: query.chars().flat_map(char::to_lowercase).collect(),
            ascii: query
                .is_ascii()
                .then(|| query.bytes().map(|b| b.to_ascii_lowercase()).collect()),
        }
    }

    /// Calls `found` for every non-overlapping match in `hay`, left to right.
    fn find_all(&self, hay: &str, mut found: impl FnMut(Range<usize>)) {
        match &self.ascii {
            // Only an ASCII line: a letter that is not ASCII can still have an ASCII lowercase (the Kelvin sign
            // lowercases to `k`), and the bytes would not show it.
            Some(needle) if hay.is_ascii() => {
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
            _ => {
                let mut i = 0;
                while i < hay.len() {
                    match match_chars_at(hay, i, &self.chars) {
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

    /// The document the search can run on: a loaded text diff with rows.
    fn searchable_doc(&self) -> Option<&std::sync::Arc<DiffDoc>> {
        self.loaded
            .as_ref()
            .map(|l| &l.doc)
            .filter(|doc| doc.text().is_some() && !doc.rows.is_empty())
    }

    /// `Find` (Ctrl+F) while the diff has the focus: opens the search of the pane pressed last (the new version
    /// when none was). With the search field focused already, the panel keeps its pane.
    pub(super) fn on_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let side = if self.search.open && self.search_field_focused(window, cx) {
            self.search.side
        } else {
            self.active_side.unwrap_or(SelSide::New)
        };
        self.open_search(side, window, cx);
    }

    fn search_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.search
            .input
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Opens the search panel over column `side` (normalized to the document's mode): restores the last text,
    /// focuses the field with its text selected and registers the search's Escape entry. Does nothing unless a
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
            self.shift_for_first_row_space(true);
            let entry = self.search_entry();
            self.ctx.ui.update(cx, |ui, cx| ui.push_view(entry, cx));
        }
        if !was_open || side_changed {
            // The matches shown belong to the other pane.
            self.search.matches = Vec::new();
            self.search.capped = false;
            self.search.debounce = None;
            self.apply_query(true, cx);
        }
        cx.notify();
    }

    fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.search.input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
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

    /// Gives the keyboard to the search field (after a click on one of the panel's buttons, so that typing and
    /// Enter go on working).
    fn focus_search_field(&self, window: &mut Window, cx: &mut App) {
        if let Some(input) = &self.search.input {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    /// Closes the search panel (its close button, Escape) and gives the keyboard back to the diff.
    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search.open {
            return;
        }
        self.hide_search(cx);
        window.focus(&self.focus, cx);
    }

    /// Closes the search panel without moving the focus.
    pub(super) fn hide_search(&mut self, cx: &mut Context<Self>) {
        if !self.search.open {
            return;
        }
        self.search_closed();
        self.remove_search_entry(cx);
        cx.notify();
    }

    /// The Escape entry of this view's search. The file history's diff has its own, so closing one diff's search
    /// leaves the other diff's entry, and with it that search, alone.
    fn search_entry(&self) -> CloseableView {
        match self.source {
            Source::Selection => CloseableView::DiffSearch,
            Source::Fixed => CloseableView::HistoryDiffSearch,
        }
    }

    fn remove_search_entry(&self, cx: &mut App) {
        let entry = self.search_entry();
        self.ctx.ui.update(cx, |ui, cx| {
            if ui.views.contains(entry) {
                ui.views.remove(entry);
                cx.emit(RepoUiEvent::ViewStackChanged);
                cx.notify();
            }
        });
    }

    /// The view is dropped (the file history closed by its own button, or reopened for another file): its open
    /// search takes its Escape entry along, or Escape would close a search that is not there.
    pub(super) fn on_release(&mut self, cx: &mut App) {
        if self.search.open {
            self.remove_search_entry(cx);
        }
    }

    /// The view stack changed: Escape may have closed the search.
    pub(super) fn on_view_stack_changed(&mut self, cx: &mut Context<Self>) {
        if self.search.open && !self.ctx.ui.read(cx).views.contains(self.search_entry()) {
            self.search_closed();
            cx.notify();
        }
    }

    fn search_closed(&mut self) {
        self.search.open = false;
        self.search.debounce = None;
        self.search.scan.cancel();
        self.search.jump_pending = false;
        self.search.steps_pending = 0;
        self.search.reveal = None;
        self.search.matches = Vec::new();
        self.search.capped = false;
        self.search.index = 0;
        self.shift_for_first_row_space(false);
    }

    /// The first row has free space of the panel's height above it while the search is open
    /// (`rows::render_row`). When that space appears or goes while the list is scrolled into the first row, the
    /// scroll position moves with it, so the shown lines stay where they are. At the very top the space is simply
    /// revealed: the first lines move down, clear of the panel.
    fn shift_for_first_row_space(&mut self, appears: bool) {
        let top = self.list.logical_scroll_top();
        if top.item_ix != 0 || top.offset_in_item <= px(0.) {
            return;
        }
        let space = self.frame.search_inset;
        let offset_in_item = if appears {
            top.offset_in_item + space
        } else {
            (top.offset_in_item - space).max(px(0.))
        };
        self.list.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item,
        });
    }

    /// A document was installed (new target, reload, mode switch): the search follows its mode and rows. `jump`:
    /// another file, go to its first match. A document without text closes the panel.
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
        // The matches belong to the rows of the document shown before.
        self.search.matches = Vec::new();
        self.search.capped = false;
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
        // A scan that still runs, and what waits for its matches, belong to the query typed before: its matches
        // must not arrive (and be scrolled to) during the new query's pause, and a step asked for them must not
        // move the new query's first match.
        self.search.scan.cancel();
        self.search.jump_pending = false;
        self.search.steps_pending = 0;
        self.search.reveal = None;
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
        cx.notify();
    }

    /// Scans the document for the query in the background (a newer scan replaces a running one; the matches shown
    /// stay until the new ones arrive). `jump` makes the first match current and scrolls to it, otherwise the
    /// current index is kept (clamped).
    fn apply_query(&mut self, jump: bool, cx: &mut Context<Self>) {
        self.search.jump_pending |= jump;
        let doc = match self.searchable_doc() {
            Some(doc) if self.search.open && !self.search.query.is_empty() => doc.clone(),
            // Nothing to scan.
            _ => {
                self.search.scan.cancel();
                self.set_matches(Found::default(), cx);
                return;
            }
        };
        let (side, query) = (self.search.side, self.search.query.clone());
        self.search.scan.start(
            cx,
            |view: &mut Self| &mut view.search.scan,
            move |cancel| find_matches(&doc, side, &query, cancel),
            |view: &mut Self, found, cx| view.set_matches(found, cx),
        );
        cx.notify();
    }

    /// The matches of a finished scan: the pending jump and the steps asked for meanwhile are applied to them.
    fn set_matches(&mut self, found: Found, cx: &mut Context<Self>) {
        let jump = std::mem::take(&mut self.search.jump_pending);
        let steps = std::mem::take(&mut self.search.steps_pending);
        let total = found.matches.len();
        self.search.index = if total == 0 {
            0
        } else if jump {
            1
        } else {
            self.search.index.clamp(1, total)
        };
        if steps != 0 {
            self.search.index = step_wrapping(self.search.index, total, steps);
        }
        self.search.matches = found.matches;
        self.search.capped = found.capped;
        if jump || steps != 0 {
            self.scroll_to_match(cx);
        }
        cx.notify();
    }

    /// Moves to the previous (`-1`) or next (`1`) match, wrapping around, and scrolls to it.
    pub fn navigate_search(&mut self, delta: isize, cx: &mut Context<Self>) {
        // Enter right after typing steps through the typed query's matches, not the previous query's: the scan
        // starts now and the step waits for its matches.
        if self.search.debounce.take().is_some() {
            self.apply_query(true, cx);
        }
        if self.search.scan.is_running() {
            self.search.steps_pending += delta;
            return;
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

    /// The current match.
    fn current_match(&self) -> Option<&SearchMatch> {
        self.search.matches.get(self.search.index.checked_sub(1)?)
    }

    /// Scrolls the current match's row into view, with a few rows above it, unless it is fully visible below the
    /// search panel already. The rows above are a guess at the row's place (their heights are not known before
    /// they are laid out), so [`Self::settle_reveal`] follows up on the next frames.
    fn scroll_to_match(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.current_match().map(|m| m.row) else {
            self.search.reveal = None;
            return;
        };
        let viewport = self.list.viewport_bounds();
        let clear_top = viewport.top() + self.frame.search_inset;
        let visible = self
            .list
            .bounds_for_item(row)
            .is_some_and(|b| b.top() >= clear_top && b.bottom() <= viewport.bottom());
        if !visible {
            self.list.scroll_to(ListOffset {
                item_ix: row.saturating_sub(SCROLL_CONTEXT_ROWS),
                offset_in_item: px(0.),
            });
        }
        self.search.reveal = Some(Reveal {
            scrolled: true,
            frames: REVEAL_FRAMES,
        });
        cx.notify();
    }

    /// Brings the current match itself into view, below the search panel. Rows wrap: the rows that
    /// [`Self::scroll_to_match`] left above the match can be higher than the viewport, and the match can sit deep
    /// in a row that is higher than the viewport. So, once the list is laid out where navigation scrolled it, this
    /// looks at where the match was painted and scrolls by the rest, on every frame until the match is in view.
    /// Called while rendering, before the list of the frame is built.
    pub(super) fn settle_reveal(&mut self, window: &mut Window) {
        let Some(reveal) = self.search.reveal.as_mut() else {
            return;
        };
        if reveal.scrolled {
            // This frame lays the list out at its new position.
            reveal.scrolled = false;
            window.request_animation_frame();
            return;
        }
        let frames_left = reveal.frames.saturating_sub(1);
        let Some(current) = self.current_match().cloned().filter(|_| frames_left > 0) else {
            self.search.reveal = None;
            return;
        };
        let key = SelKey {
            line: current.line,
            side: self.search.side,
        };
        let viewport = self.list.viewport_bounds();
        let (clear_top, clear_bottom) =
            (viewport.top() + self.frame.search_inset, viewport.bottom());
        match self
            .selection
            .painted_position(key, current.range.start as usize)
        {
            // Its row was not painted: it is outside the viewport. At the top of the list it will be.
            None => self.list.scroll_to(ListOffset {
                item_ix: current.row,
                offset_in_item: px(0.),
            }),
            Some((position, line)) => {
                let (top, bottom) = (position.y, position.y + line);
                if top >= clear_top && bottom <= clear_bottom {
                    self.search.reveal = None;
                    return;
                }
                // Up to just below the panel, or down to the end of the list, with a line to spare.
                self.list.scroll_by(if top < clear_top {
                    top - clear_top - line
                } else {
                    bottom - clear_bottom + line
                });
            }
        }
        self.search.reveal = Some(Reveal {
            scrolled: true,
            frames: frames_left,
        });
    }

    /// Records the pane a press at `position` (window coordinates) lands on: in split mode, the half of the list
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

    /// The floating search panel, placed at the top right corner of the pane it searches (a child of the list's
    /// `relative()` container); `None` while the search is closed.
    pub(super) fn render_search_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.search.open || self.searchable_doc().is_none() {
            return None;
        }
        let input = self.search.input.clone()?;
        let tokens = *cx.tokens();
        let total = self.search.matches.len();
        let has_query = !self.search.query.is_empty();
        // While the typed query waits for its matches there is no verdict yet.
        let no_results = has_query && total == 0 && !self.search.is_scanning();
        let focused = self.search_field_focused(window, cx);
        let border = if no_results {
            tokens.error
        } else if focused {
            tokens.primary_variant
        } else {
            tokens.field_border()
        };
        let focus_input = input.clone();
        let field = div()
            .id(ids::SEARCH_FIELD)
            .flex_1()
            .min_w(dp(m::SEARCH_FIELD_MIN_W))
            .h(dp(m::SEARCH_FIELD_H))
            .flex()
            .items_center()
            .px(dp(m::SEARCH_FIELD_PAD_H))
            .rounded(dp(metrics::RADIUS))
            .bg(tokens.background)
            .border(dp(1.))
            .border_color(border)
            .text_color(tokens.on_background)
            // A press on the frame's padding focuses the field too.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus_input.update(cx, |state, cx| state.focus(window, cx));
            })
            .child(
                div().flex_1().min_w_0().child(
                    field_input(
                        Input::new(&input)
                            .small()
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false),
                    )
                    .text_body2(),
                ),
            )
            .test_support();
        let counter = div()
            .id(ids::SEARCH_COUNTER)
            .flex_none()
            .min_w(dp(m::SEARCH_COUNTER_MIN_W))
            .px(dp(m::SEARCH_COUNTER_PAD_H))
            .text_body2()
            .whitespace_nowrap()
            .text_color(if no_results {
                tokens.error
            } else {
                tokens.on_background_secondary
            })
            .when(no_results, |c| c.child("No results"))
            .when(total > 0, |c| {
                let more = if self.search.capped { "+" } else { "" };
                c.child(format!("{} of {total}{more}", self.search.index))
            })
            .test_support();
        let weak = cx.entity().downgrade();
        let navigate = |delta: isize| {
            let weak = weak.clone();
            move |window: &mut Window, cx: &mut App| {
                weak.update(cx, |this, cx| {
                    this.navigate_search(delta, cx);
                    this.focus_search_field(window, cx);
                })
                .ok();
            }
        };
        let highlight_all = self.search.highlight_all;
        let toggle = {
            let weak = weak.clone();
            move |window: &mut Window, cx: &mut App| {
                weak.update(cx, |this, cx| {
                    this.set_highlight_all(!highlight_all, cx);
                    this.focus_search_field(window, cx);
                })
                .ok();
            }
        };
        let close = {
            let weak = weak.clone();
            move |window: &mut Window, cx: &mut App| {
                weak.update(cx, |this, cx| this.close_search(window, cx))
                    .ok();
            }
        };
        let panel = div()
            .id(ids::SEARCH_PANEL)
            .key_context(DIFF_SEARCH_CONTEXT)
            // A popup over the list: presses on it are its own. They reach neither the rows and the text selection
            // behind it nor the diff's root, which would take the keyboard from the field. The wheel still scrolls
            // the list under it.
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &DiffSearchNext, _, cx| this.navigate_search(1, cx)))
            .on_action(cx.listener(|this, _: &DiffSearchPrev, _, cx| this.navigate_search(-1, cx)))
            // Escape in the field: the keyboard goes back to the diff, so the next Ctrl+F opens the same pane.
            .on_action(
                cx.listener(|this, _: &gpui_kit::base::input::Escape, window, cx| {
                    this.close_search(window, cx)
                }),
            )
            .w(dp(m::SEARCH_PANEL_W))
            .min_w(dp(m::SEARCH_PANEL_MIN_W))
            .h(dp(m::SEARCH_PANEL_H))
            .flex()
            .items_center()
            .gap(dp(m::SEARCH_PANEL_GAP))
            .px(dp(m::SEARCH_PANEL_PAD))
            .overflow_hidden()
            .rounded(dp(metrics::RADIUS))
            .bg(tokens.surface)
            .border(dp(1.))
            .border_color(tokens.popup_border())
            .shadow(vec![BoxShadow {
                color: tokens.menu_shadow(),
                offset: point(px(0.), px(2.)),
                blur_radius: px(5.),
                spread_radius: px(1.),
                inset: false,
            }])
            .child(field)
            .child(counter)
            .child(panel_button(
                PanelButton {
                    id: ids::SEARCH_PREV,
                    role: AppIcon::ArrowUp,
                    tooltip: "Previous match",
                    hint: Some("Shift+Enter"),
                    toggled: false,
                    enabled: total > 0,
                },
                navigate(-1),
                &tokens,
            ))
            .child(panel_button(
                PanelButton {
                    id: ids::SEARCH_NEXT,
                    role: AppIcon::ExpandMore,
                    tooltip: "Next match",
                    hint: Some("Enter"),
                    toggled: false,
                    enabled: total > 0,
                },
                navigate(1),
                &tokens,
            ))
            .child(panel_button(
                PanelButton {
                    id: ids::SEARCH_HIGHLIGHT_ALL,
                    role: AppIcon::HighlightAll,
                    tooltip: "Highlight all matches",
                    hint: None,
                    toggled: highlight_all,
                    enabled: true,
                },
                toggle,
                &tokens,
            ))
            .child(panel_button(
                PanelButton {
                    id: ids::SEARCH_CLOSE,
                    role: AppIcon::Close,
                    tooltip: "Close",
                    hint: Some("Esc"),
                    toggled: false,
                    enabled: true,
                },
                close,
                &tokens,
            ))
            .test_support();
        // The pane's top right corner: an unstyled row over the pane (no hitbox, so presses beside the panel go to
        // the rows) that ends before the scrollbar or the split divider. The panel shrinks with a narrow pane down
        // to its smallest width and then reaches into the other pane: from the old pane it grows to the right
        // (it would leave the view on the left), from the new pane to the left.
        let margin = metrics::dpx(m::SEARCH_PANEL_MARGIN, window);
        let scrollbar = px(m::SCROLLBAR_W_PX);
        let half_divider = metrics::dpx(m::SPLIT_DIVIDER_W / 2., window);
        let old_pane_room =
            self.list.viewport_bounds().size.width / 2. - margin * 2. - half_divider;
        let old_pane_too_narrow = old_pane_room < metrics::dpx(m::SEARCH_PANEL_MIN_W, window);
        let pane = div().absolute().top_0().flex().justify_end().pt(margin);
        let pane = match self.search.side {
            SelSide::Unified => pane.left_0().right_0().pl(margin).pr(margin + scrollbar),
            SelSide::New => pane
                .right_0()
                .w_1_2()
                .pl(margin + half_divider)
                .pr(margin + scrollbar),
            SelSide::Old => pane
                .left_0()
                .w_1_2()
                .pl(margin)
                .pr(margin + half_divider)
                .when(old_pane_too_narrow, |pane| pane.justify_start()),
        };
        Some(pane.child(panel).into_any_element())
    }
}

/// A button of the search panel.
struct PanelButton {
    id: &'static str,
    role: AppIcon,
    tooltip: &'static str,
    /// The key that does the same.
    hint: Option<&'static str>,
    /// A toggle that is on.
    toggled: bool,
    enabled: bool,
}

/// A square icon button of the search panel with an instant tooltip; a disabled one is dimmed and does nothing.
fn panel_button(
    button: PanelButton,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    tokens: &Tokens,
) -> AnyElement {
    let tokens = *tokens;
    let color = if button.enabled {
        tokens.on_background
    } else {
        tokens.disabled_content()
    };
    div()
        .id(button.id)
        .flex_none()
        .size(dp(m::SEARCH_BUTTON))
        .flex()
        .items_center()
        .justify_center()
        .rounded(dp(metrics::RADIUS))
        .when(button.toggled, |b| b.bg(tokens.on_background.alpha(0.2)))
        .when(button.enabled, |b| {
            b.cursor_pointer()
                .when(!button.toggled, |b| {
                    b.hover(move |s| s.bg(tokens.hover_layer()))
                })
                .active(move |s| s.bg(tokens.press_layer()))
                .on_click(move |_, window, cx| on_click(window, cx))
        })
        .instant_tooltip(button.tooltip, button.hint.map(SharedString::from))
        .child(icon(button.role, m::SEARCH_BUTTON_ICON, color))
        .test_support()
        .into_any_element()
}

#[cfg(test)]
mod tests;
