use core::prelude::v1::test;

use std::ops::Range;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, Hsla, Modifiers, Pixels,
    TestAppContext, px,
};

use super::{MAX_MATCHES, Needle, SearchMatch, find_matches, side_for, step_wrapping};
use crate::backend::{CancelToken, DiffTarget, RelaPath};
use crate::diff::model::{DiffMode, build_doc};
use crate::diff::rows::highlights;
use crate::diff::selection::{SelKey, SelSide};
use crate::diff::{DiffView, ids};
use crate::settings::{self, DiffViewMode};
use crate::tab::RepoTab;
use crate::tab::ui::{CloseableView, FileList};
use crate::test_support::geometry::bounds;
use crate::test_support::{DEFAULT_SIZE, Fixture, mount_fixture};
use crate::theme::ActiveTokens as _;

/// The find shortcut (`secondary-f`) on this platform.
const FIND: &str = if cfg!(target_os = "macos") {
    "cmd-f"
} else {
    "ctrl-f"
};

/// Select all in the focused input on this platform.
const SELECT_ALL: &str = if cfg!(target_os = "macos") {
    "cmd-a"
} else {
    "ctrl-a"
};

fn find(hay: &str, query: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    Needle::new(query).find_all(hay, |r| out.push(r));
    out
}

// ───────────────────────────── matcher ─────────────────────────────

#[test]
fn matching_is_case_insensitive_and_non_overlapping() {
    assert_eq!(find("Foo foo FOO", "foo"), vec![0..3, 4..7, 8..11]);
    assert_eq!(
        find("aaaa", "aa"),
        vec![0..2, 2..4],
        "matches do not overlap"
    );
    assert_eq!(
        find("abc", "abcd"),
        Vec::<Range<usize>>::new(),
        "a needle longer than the line"
    );
    assert_eq!(
        find("grüße GRÜSSE", "a"),
        Vec::<Range<usize>>::new(),
        "ASCII needles never match inside multi-byte chars"
    );
    assert_eq!(
        find("Größe", "e"),
        vec![6..7],
        "byte offsets after multi-byte chars"
    );
}

#[test]
fn non_ascii_needles_match_case_insensitively_on_char_boundaries() {
    let hay = "Äpfel und äpfel, ÄPFEL";
    let found = find(hay, "äPFEL");
    assert_eq!(found.len(), 3, "all three spellings match: {found:?}");
    for r in &found {
        assert!(
            hay.is_char_boundary(r.start) && hay.is_char_boundary(r.end),
            "{r:?} lies on char boundaries"
        );
        assert_eq!(hay[r.clone()].to_lowercase(), "äpfel");
    }
    assert_eq!(find("ПРИВЕТ мир", "привет"), vec![0.."ПРИВЕТ".len()]);
}

/// A letter that is not ASCII while its lowercase is (the Kelvin sign, U+212A, lowercases to `k`) matches an
/// ASCII query as it matches its own spelling: both kinds of query fold case the same way.
#[test]
fn ascii_queries_fold_non_ascii_letters_too() {
    let hay = "\u{212A}k 1 K";
    let all = vec![0..3, 3..4, 7..8];
    assert_eq!(find(hay, "k"), all, "an ASCII query finds the Kelvin sign");
    assert_eq!(find(hay, "K"), all);
    assert_eq!(find(hay, "\u{212A}"), all, "as its own spelling does");
    assert_eq!(
        find("Kk", "k"),
        vec![0..1, 1..2],
        "ASCII lines are matched as before"
    );
}

#[test]
fn step_wraps_around_in_both_directions() {
    assert_eq!(step_wrapping(0, 0, 1), 0, "no matches");
    assert_eq!(step_wrapping(0, 0, -1), 0, "no matches");
    assert_eq!(step_wrapping(1, 3, 1), 2);
    assert_eq!(
        step_wrapping(3, 3, 1),
        1,
        "next after the last is the first"
    );
    assert_eq!(
        step_wrapping(1, 3, -1),
        3,
        "previous before the first is the last"
    );
    assert_eq!(
        step_wrapping(0, 3, 1),
        1,
        "from no match forward: the first"
    );
    assert_eq!(
        step_wrapping(0, 3, -1),
        3,
        "from no match backward: the last"
    );
}

#[test]
fn side_follows_the_document_mode() {
    assert_eq!(side_for(DiffMode::Unified, SelSide::Old), SelSide::Unified);
    assert_eq!(side_for(DiffMode::Split, SelSide::Unified), SelSide::New);
    assert_eq!(side_for(DiffMode::Split, SelSide::Old), SelSide::Old);
}

/// `src/lib.rs` with 40 committed lines; line 5 changed to "line FIVE changed" and line 30 to "line thirty
/// changed" in the worktree (two hunks).
fn modified_fixture() -> Fixture {
    let fx = Fixture::new();
    let numbered: String = (1..=40).map(|i| format!("line {i}\n")).collect();
    fx.write("src/lib.rs", &numbered);
    fx.commit_all("init");
    let text: String = (1..=40)
        .map(|i| match i {
            5 => "line FIVE changed\n".to_owned(),
            30 => "line thirty changed\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    fx.write("src/lib.rs", &text);
    fx
}

fn unstaged_doc(fx: &Fixture, path: &str, mode: DiffMode) -> crate::diff::model::DiffDoc {
    let rt = fx.runtime();
    let undo = crate::backend::handle::UndoSettings {
        enabled: false,
        ..crate::backend::handle::UndoSettings::default()
    };
    let handle = crate::backend::handle::open_repo(&rt, fx.path(), &undo).expect("open");
    let target = DiffTarget::Unstaged {
        path: RelaPath::from(path),
        previous_path: None,
    };
    let diff = crate::backend::diff::file_diff(&handle.repo, &target, false, &CancelToken::new())
        .expect("diff");
    build_doc(std::sync::Arc::new(diff), mode, 1, &CancelToken::new())
}

/// The matches of a whole scan.
fn matches_of(doc: &crate::diff::model::DiffDoc, side: SelSide, query: &str) -> Vec<SearchMatch> {
    find_matches(doc, side, query, &CancelToken::new()).matches
}

fn texts(doc: &crate::diff::model::DiffDoc, matches: &[SearchMatch]) -> Vec<String> {
    matches
        .iter()
        .map(|m| {
            doc.texts[m.line as usize][m.range.start as usize..m.range.end as usize].to_owned()
        })
        .collect()
}

#[test]
fn unified_searches_every_shown_line_and_split_one_side() {
    let fx = modified_fixture();
    let unified = unstaged_doc(&fx, "src/lib.rs", DiffMode::Unified);
    let found = matches_of(&unified, SelSide::Unified, "five");
    assert_eq!(
        texts(&unified, &found),
        ["FIVE"],
        "the added line matches; the removed 'line 5' does not contain 'five'"
    );
    let found = matches_of(&unified, SelSide::Unified, "line 5");
    assert_eq!(
        found.len(),
        1,
        "the removed line is searched in unified mode too"
    );
    assert!(
        matches_of(&unified, SelSide::Unified, "line 20").is_empty(),
        "lines outside the hunks are not shown, so not searched"
    );
    assert!(
        matches_of(&unified, SelSide::Unified, "").is_empty(),
        "an empty query matches nothing"
    );

    let split = unstaged_doc(&fx, "src/lib.rs", DiffMode::Split);
    assert_eq!(
        matches_of(&split, SelSide::Old, "changed").len(),
        0,
        "the old version has no 'changed'"
    );
    let new = matches_of(&split, SelSide::New, "changed");
    assert_eq!(new.len(), 2, "both changed lines are in the new version");
    assert_eq!(matches_of(&split, SelSide::Old, "line 5").len(), 1);
    assert_eq!(matches_of(&split, SelSide::New, "line 5").len(), 0);
    // Context lines are in both versions.
    assert_eq!(
        matches_of(&split, SelSide::Old, "line 8").len(),
        1,
        "a context line"
    );
    assert_eq!(
        matches_of(&split, SelSide::New, "line 8").len(),
        1,
        "a context line"
    );
    assert!(
        new.windows(2).all(|w| w[0].row < w[1].row),
        "matches are ordered by row"
    );
}

/// A scan collects at most `MAX_MATCHES` matches and says that the document has more; a cancelled scan stops.
#[test]
fn a_scan_is_bounded_and_cancellable() {
    let fx = Fixture::new();
    fx.write("keep.txt", "keep\n");
    fx.commit_all("init");
    // 2,100 new lines of 50 letters: 105,000 matches of "a", 2,100 of the whole line.
    let line = format!("{}\n", "a".repeat(50));
    fx.write("many.txt", &line.repeat(2_100));
    let doc = unstaged_doc(&fx, "many.txt", DiffMode::Unified);
    let found = find_matches(&doc, SelSide::Unified, "a", &CancelToken::new());
    assert_eq!(
        found.matches.len(),
        MAX_MATCHES,
        "the scan stops at the limit"
    );
    assert!(found.capped, "and says that there are more matches");
    let last = found.matches.last().expect("matches");
    assert_eq!(
        (last.row, last.range.clone()),
        (2_000, 49..50),
        "the matches are the first ones of the document, in order (row 0 is the hunk header)"
    );
    let found = find_matches(&doc, SelSide::Unified, &"A".repeat(50), &CancelToken::new());
    assert_eq!(
        (found.matches.len(), found.capped),
        (2_100, false),
        "below the limit every match is collected"
    );
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert!(
        find_matches(&doc, SelSide::Unified, "a", &cancelled)
            .matches
            .is_empty(),
        "a cancelled scan does not walk the document"
    );
}

#[test]
fn search_backgrounds_cover_the_change_background_and_keep_syntax_colours() {
    let tokens = crate::theme::builtin::dark();
    let current: Hsla = tokens.search_match_current();
    let change = tokens.diff_content_added;
    let inline = std::slice::from_ref(&(4..9));
    let runs = highlights(
        "let abc = 1;",
        inline,
        &[(0..3, crate::diff::highlight::SyntaxToken::Keyword)],
        &[(2..6, current)],
        Some(change),
        &tokens,
    );
    let at = |offset: usize| {
        runs.iter()
            .find(|(r, _)| r.contains(&offset))
            .map(|(_, style)| (style.color, style.background_color))
    };
    assert_eq!(
        at(0),
        Some((Some(tokens.diff_keyword), None)),
        "syntax only"
    );
    assert_eq!(
        at(2),
        Some((Some(tokens.diff_keyword), Some(current))),
        "the keyword keeps its colour under the match"
    );
    assert_eq!(
        at(4),
        Some((None, Some(current))),
        "the match covers the change background"
    );
    assert_eq!(
        at(7),
        Some((None, Some(change))),
        "the change background after the match"
    );
    assert!(
        runs.windows(2).all(|w| w[0].0.end <= w[1].0.start),
        "runs do not overlap: {runs:?}"
    );
}

// ───────────────────────────── view ─────────────────────────────

fn diff_view(tab: &Entity<RepoTab>, cx: &mut TestAppContext) -> Entity<DiffView> {
    cx.update(|cx| tab.read(cx).views().diff.clone())
}

fn select(cx: &mut TestAppContext, tab: &Entity<RepoTab>, path: &str) {
    cx.update(|cx| {
        let ui = tab.read(cx).ctx().ui.clone();
        ui.update(cx, |ui, cx| {
            ui.click_file(
                FileList::Unstaged,
                RelaPath::from(path),
                Modifiers::default(),
                &[],
                cx,
            )
        });
    });
    cx.run_until_parked();
}

fn draw(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        window.render_frame(cx);
    })
    .expect("window");
}

fn press(cx: &mut TestAppContext, handle: AnyWindowHandle, key: &str) {
    cx.update_window(handle, |_, window, cx| window.press(key, cx))
        .expect("window");
    cx.run_until_parked();
    draw(cx, handle);
}

fn type_text(cx: &mut TestAppContext, handle: AnyWindowHandle, text: &str) {
    cx.update_window(handle, |_, window, cx| window.input(text, cx))
        .expect("window");
    // Let the debounced scan run.
    cx.run_until_parked();
    cx.executor()
        .advance_clock(crate::log_view::search::QUERY_DEBOUNCE + Duration::from_millis(1));
    cx.run_until_parked();
    draw(cx, handle);
}

fn focus_frame(cx: &mut TestAppContext, handle: AnyWindowHandle, tab: &Entity<RepoTab>) {
    cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        tab.update(cx, |tab, cx| tab.focus(window, cx));
    })
    .expect("window");
    cx.run_until_parked();
}

/// `(open, side, index, total)` of the diff's search.
fn state(view: &Entity<DiffView>, cx: &mut TestAppContext) -> (bool, SelSide, usize, usize) {
    cx.update(|cx| {
        let s = view.read(cx).search();
        (s.is_open(), s.side(), s.index(), s.matches().len())
    })
}

fn views(tab: &Entity<RepoTab>, cx: &mut TestAppContext) -> Vec<CloseableView> {
    cx.update(|cx| tab.read(cx).ctx().ui.read(cx).views.as_slice().to_vec())
}

/// Ctrl+F in the focused diff opens the bar; typing finds matches, Enter / Shift+Enter step and wrap around, and
/// Escape closes the bar but keeps the diff.
#[gpui_kit::test]
fn ctrl_f_opens_the_diff_search_and_navigation_wraps(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    cx.update_window(handle, |_, window, cx| {
        window.click((ids::TEXT, 2usize), cx);
    })
    .expect("window");
    cx.run_until_parked();
    press(cx, handle, FIND);
    assert!(state(&view, cx).0, "Ctrl+F opened the search");
    cx.update_window(handle, |_, window, _| {
        assert!(
            window.try_find(ids::SEARCH_PANEL).is_some(),
            "the panel is shown"
        );
    })
    .expect("window");
    assert_eq!(
        views(&tab, cx).last(),
        Some(&CloseableView::DiffSearch),
        "the search is what Escape closes first"
    );
    type_text(cx, handle, "changed");
    assert_eq!(state(&view, cx), (true, SelSide::Unified, 1, 2));
    press(cx, handle, "enter");
    assert_eq!(state(&view, cx).2, 2, "Enter moves to the next match");
    press(cx, handle, "enter");
    assert_eq!(state(&view, cx).2, 1, "and wraps around to the first");
    press(cx, handle, "shift-enter");
    assert_eq!(
        state(&view, cx).2,
        2,
        "Shift+Enter wraps around to the last"
    );
    let row = cx.update(|cx| view.read(cx).search().matches()[1].row);
    cx.update_window(handle, |_, window, _| {
        assert!(
            window.try_find((ids::TEXT, row)).is_some(),
            "the current match's row is scrolled into view"
        );
    })
    .expect("window");
    press(cx, handle, "escape");
    assert!(!state(&view, cx).0, "Escape closed the search");
    assert!(
        cx.update(|cx| view.read(cx).doc().is_some()),
        "the diff stays open"
    );
    assert!(views(&tab, cx).contains(&CloseableView::Diff));
    // Opening again restores the query.
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    assert_eq!(
        state(&view, cx),
        (true, SelSide::Unified, 1, 2),
        "the query is kept"
    );
}

fn click(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &'static str) {
    cx.update_window(handle, |_, window, cx| window.click(id, cx))
        .expect("window");
    cx.run_until_parked();
    draw(cx, handle);
}

fn query(view: &Entity<DiffView>, cx: &mut TestAppContext) -> String {
    cx.update(|cx| view.read(cx).search().query().to_string())
}

/// A click on an arrow and then on the field: the field has the keyboard again and typing edits the query (the
/// diff's root must not take the focus back from its own search field).
#[gpui_kit::test]
fn the_field_stays_editable_after_the_arrows(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    type_text(cx, handle, "line");
    assert_eq!(query(&view, cx), "line");
    click(cx, handle, ids::SEARCH_NEXT);
    assert_eq!(state(&view, cx).2, 2, "the arrow moved to the next match");
    click(cx, handle, ids::SEARCH_FIELD);
    type_text(cx, handle, "x");
    assert_eq!(
        query(&view, cx).len(),
        5,
        "typing after a click on the field edits the query"
    );
}

fn rect(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Bounds<Pixels> {
    cx.update_window(handle, |_, window, _| bounds(window, id))
        .expect("window")
}

fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() < px(0.5)
}

fn open_over(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    view: &Entity<DiffView>,
    side: SelSide,
) {
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.open_search(side, window, cx))
    })
    .expect("window");
    cx.run_until_parked();
    draw(cx, handle);
}

/// Whether the search field / the diff's own focus target has the keyboard.
fn focus_of(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    view: &Entity<DiffView>,
) -> (bool, bool) {
    cx.update_window(handle, |_, window, cx| {
        let view = view.read(cx);
        (
            view.search_field_focused(window, cx),
            view.focus.is_focused(window),
        )
    })
    .expect("window")
}

/// The panel floats over the top right corner of the pane it searches: the whole list in unified mode, the right
/// half for the new version and the left half for the old one, clear of the scrollbar and the split divider.
#[gpui_kit::test]
fn the_panel_floats_at_the_top_right_of_the_searched_pane(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    let (margin, scrollbar, half_divider) = (px(8.), px(16.), px(2.));

    let (list, panel) = (
        rect(cx, handle, ids::LIST),
        rect(cx, handle, ids::SEARCH_PANEL),
    );
    assert!(near(panel.top(), list.top() + margin), "8 below the header");
    assert!(
        near(panel.right(), list.right() - scrollbar - margin),
        "unified: at the list's end, clear of the scrollbar"
    );
    assert!(near(panel.size.width, px(380.)), "380 wide: {panel:?}");
    assert!(near(panel.size.height, px(36.)), "36 high: {panel:?}");
    let close = rect(cx, handle, ids::SEARCH_CLOSE);
    assert!(
        close.right() <= panel.right() && close.left() > rect(cx, handle, ids::SEARCH_NEXT).left(),
        "the close button is the last one in the panel"
    );

    cx.update(|cx| settings::update(cx, |s| s.diff_view = DiffViewMode::Split));
    cx.run_until_parked();
    draw(cx, handle);
    assert_eq!(state(&view, cx).1, SelSide::New);
    let (list, panel) = (
        rect(cx, handle, ids::LIST),
        rect(cx, handle, ids::SEARCH_PANEL),
    );
    let middle = list.left() + list.size.width / 2.;
    assert!(
        near(panel.right(), list.right() - scrollbar - margin),
        "new version: at the end of the right pane"
    );
    assert!(
        panel.left() > middle + half_divider + margin - px(0.5),
        "new version: inside the right pane ({panel:?}, middle {middle:?})"
    );

    open_over(cx, handle, &view, SelSide::Old);
    let panel = rect(cx, handle, ids::SEARCH_PANEL);
    assert!(
        near(panel.right(), middle - half_divider - margin),
        "old version: at the end of the left pane, before the divider ({panel:?}, middle {middle:?})"
    );
    assert!(
        panel.left() > list.left() + margin - px(0.5),
        "old version: inside the left pane"
    );
    assert!(near(panel.top(), list.top() + margin));
}

/// Presses on the panel are the panel's own: they do not choose a pane, and its buttons leave the keyboard in the
/// field.
#[gpui_kit::test]
fn presses_on_the_panel_stay_in_the_panel(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    cx.update(|cx| settings::update(cx, |s| s.diff_view = DiffViewMode::Split));
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    cx.update_window(handle, |_, window, cx| {
        window.click((ids::TEXT_OLD, 2usize), cx)
    })
    .expect("window");
    cx.run_until_parked();
    let active = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).active_side);
    assert_eq!(active(cx), Some(SelSide::Old), "the left pane was pressed");
    // The panel over the right pane.
    open_over(cx, handle, &view, SelSide::New);
    type_text(cx, handle, "line");
    click(cx, handle, ids::SEARCH_COUNTER);
    assert_eq!(
        active(cx),
        Some(SelSide::Old),
        "a press on the panel is not a press on the pane behind it"
    );
    assert_eq!(state(&view, cx).2, 1);
    for (id, index) in [(ids::SEARCH_NEXT, 2), (ids::SEARCH_PREV, 1)] {
        click(cx, handle, id);
        assert_eq!(state(&view, cx).2, index, "{id} moved the current match");
        assert_eq!(
            focus_of(cx, handle, &view),
            (true, false),
            "{id} leaves the keyboard in the field"
        );
    }
    click(cx, handle, ids::SEARCH_HIGHLIGHT_ALL);
    assert!(cx.update(|cx| view.read(cx).search().highlight_all()));
    assert_eq!(focus_of(cx, handle, &view), (true, false));
    assert!(
        !cx.update(|cx| view.read(cx).selection().has_selection(cx)),
        "no text selection began behind the panel"
    );
    click(cx, handle, ids::SEARCH_CLOSE);
    assert!(!state(&view, cx).0, "the close button closed the search");
    assert_eq!(
        focus_of(cx, handle, &view),
        (false, true),
        "the keyboard is back in the diff"
    );
}

/// Escape closes the search and leaves the keyboard in the diff (from the field and from the diff's text), so the
/// next Ctrl+F opens the pane used before instead of falling back to the new version.
#[gpui_kit::test]
fn escape_gives_the_keyboard_back_to_the_diff(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    cx.update(|cx| settings::update(cx, |s| s.diff_view = DiffViewMode::Split));
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    cx.update_window(handle, |_, window, cx| {
        window.click((ids::TEXT_OLD, 2usize), cx)
    })
    .expect("window");
    cx.run_until_parked();
    press(cx, handle, FIND);
    assert_eq!(state(&view, cx).1, SelSide::Old);
    assert_eq!(focus_of(cx, handle, &view), (true, false));

    // Escape in the field.
    press(cx, handle, "escape");
    assert!(!state(&view, cx).0, "Escape closed the search");
    assert_eq!(
        focus_of(cx, handle, &view),
        (false, true),
        "the keyboard is in the diff"
    );
    assert!(
        views(&tab, cx).contains(&CloseableView::Diff)
            && !views(&tab, cx).contains(&CloseableView::DiffSearch),
        "only the search left the view stack"
    );
    press(cx, handle, FIND);
    assert_eq!(
        (state(&view, cx).0, state(&view, cx).1),
        (true, SelSide::Old),
        "Ctrl+F opens the same pane again"
    );

    // Escape while the diff's text has the keyboard and the search is open.
    cx.update_window(handle, |_, window, cx| {
        window.click((ids::TEXT_NEW, 4usize), cx)
    })
    .expect("window");
    cx.run_until_parked();
    draw(cx, handle);
    assert!(
        state(&view, cx).0,
        "a press in the text keeps the search open"
    );
    assert_eq!(focus_of(cx, handle, &view), (false, true));
    press(cx, handle, "escape");
    assert!(!state(&view, cx).0, "Escape closed the search");
    assert!(
        cx.update(|cx| view.read(cx).doc().is_some())
            && views(&tab, cx).contains(&CloseableView::Diff),
        "the diff stays open"
    );
    assert_eq!(focus_of(cx, handle, &view), (false, true));
    press(cx, handle, FIND);
    assert_eq!(state(&view, cx).1, SelSide::New, "the pane pressed last");
}

/// No match is left behind the panel: at the top of the file the first row keeps free space above it while the
/// search is open, and navigation scrolls a match below the panel.
#[gpui_kit::test]
fn matches_are_never_left_behind_the_panel(cx: &mut TestAppContext) {
    let fx = Fixture::new();
    let numbered: String = (1..=400).map(|i| format!("line {i}\n")).collect();
    fx.write("big.txt", &numbered);
    fx.commit_all("init");
    fx.write("big.txt", &numbered.replace("line 300\n", "needle\n"));
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    cx.update(|cx| settings::update(cx, |s| s.diff_full_file = true));
    select(cx, &tab, "big.txt");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    let first_row_top = rect(cx, handle, (ids::HUNK, 0usize)).top();
    press(cx, handle, FIND);
    let current_row = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let search = view.read(cx).search();
            search.matches()[search.index() - 1].row
        })
    };
    let assert_clear = |cx: &mut TestAppContext, what: &str| {
        let row = current_row(cx);
        let (text, panel, list) = (
            rect(cx, handle, (ids::TEXT, row)),
            rect(cx, handle, ids::SEARCH_PANEL),
            rect(cx, handle, ids::LIST),
        );
        assert!(
            text.top() >= panel.bottom() && text.bottom() <= list.bottom(),
            "{what}: row {row} at {text:?} is below the panel {panel:?} and inside the list {list:?}"
        );
    };

    // The very first line of the file, with the list at its top.
    type_text(cx, handle, "line 1");
    assert_eq!(current_row(cx), 1, "the first line follows the hunk header");
    assert!(
        near(
            rect(cx, handle, (ids::HUNK, 0usize)).top(),
            first_row_top + px(48.)
        ),
        "the first row moved down by the space the panel covers"
    );
    assert_clear(cx, "the first line");

    // A match far below: scrolled to, below the panel.
    press(cx, handle, SELECT_ALL);
    type_text(cx, handle, "needle");
    assert_eq!(state(&view, cx), (true, SelSide::Unified, 1, 1));
    assert!(current_row(cx) > 250, "the changed line is far down");
    assert_clear(cx, "a match far below");

    // Back to the top.
    press(cx, handle, SELECT_ALL);
    type_text(cx, handle, "line 2");
    assert_eq!(current_row(cx), 2);
    assert_clear(cx, "back at the top");

    // Closing takes the free space away again.
    press(cx, handle, "escape");
    assert!(
        near(rect(cx, handle, (ids::HUNK, 0usize)).top(), first_row_top),
        "the first row is back at the top of the list"
    );
}

/// Rows wrap, so the rows above a match can be higher than the viewport, and a match can sit deep in a row that is
/// higher than the viewport. Navigation brings the match itself into view, below the panel.
#[gpui_kit::test]
fn a_match_among_long_wrapped_lines_is_brought_into_view(cx: &mut TestAppContext) {
    // 60 lines of 1,440 letters: each wraps into more than a dozen lines of the pane.
    let long = "lorem ipsum dolor ".repeat(80);
    let committed: String = (0..60).map(|_| format!("{long}\n")).collect();
    let changed: String = (0..60)
        .map(|i| match i {
            // At the very end of a long line, and at the very start of one.
            39 => format!("{}needle\n", "lorem ipsum dolor ".repeat(79)),
            49 => format!("needle {long}\n"),
            _ => format!("{long}\n"),
        })
        .collect();
    let fx = Fixture::new();
    fx.write("prose.txt", &committed);
    fx.commit_all("init");
    fx.write("prose.txt", &changed);
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    cx.update(|cx| settings::update(cx, |s| s.diff_full_file = true));
    select(cx, &tab, "prose.txt");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    let row_height = rect(cx, handle, (ids::LINE, 1usize)).size.height;
    let list = rect(cx, handle, ids::LIST);
    assert!(
        row_height * 4. > list.size.height,
        "four rows ({row_height:?} each) are higher than the list ({list:?})"
    );
    // Where the current match was painted: the top and the bottom of its line.
    let painted = |cx: &mut TestAppContext| {
        // The view needs a few frames to see where the rows it scrolled to really are.
        for _ in 0..4 {
            draw(cx, handle);
        }
        cx.update(|cx| {
            let view = view.read(cx);
            let search = view.search();
            let current = &search.matches()[search.index() - 1];
            let key = SelKey {
                line: current.line,
                side: search.side(),
            };
            view.selection()
                .painted_position(key, current.range.start as usize)
                .map(|(position, line)| (position.y, position.y + line))
        })
    };
    let assert_in_view = |cx: &mut TestAppContext, what: &str| {
        let position = painted(cx);
        let (panel, list) = (
            rect(cx, handle, ids::SEARCH_PANEL),
            rect(cx, handle, ids::LIST),
        );
        assert!(
            position.is_some_and(|(top, bottom)| top >= panel.bottom() && bottom <= list.bottom()),
            "{what}: painted at {position:?}, below the panel {panel:?} and inside the list {list:?}"
        );
    };

    type_text(cx, handle, "needle");
    assert_eq!(state(&view, cx), (true, SelSide::Unified, 1, 2));
    assert_in_view(cx, "a match at the end of a line higher than a dozen lines");
    press(cx, handle, "enter");
    assert_eq!(state(&view, cx).2, 2);
    assert_in_view(cx, "a match below rows that are higher than the list");
    press(cx, handle, "enter");
    assert_eq!(state(&view, cx).2, 1, "wrapped around");
    assert_in_view(cx, "back up to the first match");
}

/// A query without matches: nothing is current and the arrows do nothing.
#[gpui_kit::test]
fn no_results_disable_the_arrows(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    type_text(cx, handle, "nothing like this");
    assert_eq!(state(&view, cx), (true, SelSide::Unified, 0, 0));
    for id in [ids::SEARCH_NEXT, ids::SEARCH_PREV] {
        click(cx, handle, id);
        assert_eq!(state(&view, cx).2, 0, "{id} has nothing to move to");
    }
    press(cx, handle, "enter");
    assert_eq!(state(&view, cx), (true, SelSide::Unified, 0, 0));
}

/// The document is scanned in the background, not in the keystroke's own update: the matches arrive later, and
/// a step asked for meanwhile (Enter right after typing) is taken when they do.
#[gpui_kit::test]
fn the_scan_runs_in_the_background_and_takes_queued_steps(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    cx.update_window(handle, |_, window, cx| window.input("changed", cx))
        .expect("window");
    cx.run_until_parked();
    let scan = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let search = view.read(cx).search();
            (
                search.debounce.is_some(),
                search.scan.is_running(),
                search.is_scanning(),
            )
        })
    };
    assert_eq!(
        scan(cx),
        (true, false, true),
        "the typed query waits for the pause"
    );
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .expect("window");
    assert_eq!(
        scan(cx),
        (false, true, true),
        "Enter started the scan, which runs in the background"
    );
    assert_eq!(
        state(&view, cx),
        (true, SelSide::Unified, 0, 0),
        "no matches yet"
    );
    cx.run_until_parked();
    assert_eq!(scan(cx), (false, false, false), "the scan finished");
    assert_eq!(
        state(&view, cx),
        (true, SelSide::Unified, 2, 2),
        "the first match became current and the queued step moved on to the second"
    );
    assert!(!cx.update(|cx| view.read(cx).search().capped()));

    // Closing cancels a running scan: its matches never arrive.
    cx.update_window(handle, |_, window, cx| {
        window.press(SELECT_ALL, cx);
        window.input("line", cx);
    })
    .expect("window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .expect("window");
    assert!(scan(cx).1, "a scan of the new query runs");
    cx.update_window(handle, |_, window, cx| window.press("escape", cx))
        .expect("window");
    cx.run_until_parked();
    assert_eq!(
        state(&view, cx),
        (false, SelSide::Unified, 0, 0),
        "the closed search has no matches"
    );
}

/// A changed query takes the scan of the query typed before and what waited for it along: those matches never
/// arrive, and a step asked for them does not move the new query's first match.
#[gpui_kit::test]
fn a_new_query_drops_the_scan_of_the_old_one(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    cx.update_window(handle, |_, window, cx| window.input("changed", cx))
        .expect("window");
    cx.run_until_parked();
    // Enter starts the scan of "changed" and waits for it with one step.
    cx.update_window(handle, |_, window, cx| window.press("enter", cx))
        .expect("window");
    let pending = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let search = view.read(cx).search();
            (search.scan.is_running(), search.steps_pending)
        })
    };
    assert_eq!(pending(cx), (true, 1));

    // Another query before that scan is done.
    cx.update_window(handle, |_, window, cx| {
        window.press(SELECT_ALL, cx);
        window.input("line", cx);
    })
    .expect("window");
    assert_eq!(
        pending(cx),
        (false, 0),
        "the scan of the old query is cancelled and its step forgotten"
    );
    cx.run_until_parked();
    assert_eq!(
        state(&view, cx),
        (true, SelSide::Unified, 0, 0),
        "the matches of the old query never arrive"
    );
    assert_eq!(query(&view, cx), "line");

    // The pause passes: the new query's scan, with its first match current.
    cx.executor()
        .advance_clock(crate::log_view::search::QUERY_DEBOUNCE + Duration::from_millis(1));
    cx.run_until_parked();
    let (open, _, index, total) = state(&view, cx);
    assert!(open && total > 2, "the matches of \"line\": {total}");
    assert_eq!(index, 1, "the first match is current");
}

/// Split mode: the search opens over the panel pressed last; from outside the diff it opens over the new version.
/// Switching to unified mode searches every line.
#[gpui_kit::test]
fn split_search_follows_the_pressed_panel(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    cx.update(|cx| settings::update(cx, |s| s.diff_view = DiffViewMode::Split));
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);

    // Nothing in the diff focused: the new version.
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    type_text(cx, handle, "line 5");
    assert_eq!(
        state(&view, cx),
        (true, SelSide::New, 0, 0),
        "the new version has no 'line 5'"
    );
    cx.update_window(handle, |_, window, cx| window.click(ids::SEARCH_CLOSE, cx))
        .expect("window");
    cx.run_until_parked();

    // A press in the left panel, then Ctrl+F: the old version.
    cx.update_window(handle, |_, window, cx| {
        window.click((ids::TEXT_OLD, 2usize), cx)
    })
    .expect("window");
    cx.run_until_parked();
    press(cx, handle, FIND);
    assert_eq!(
        state(&view, cx),
        (true, SelSide::Old, 1, 1),
        "the removed 'line 5'"
    );

    // Ctrl+F again in the field keeps the column.
    press(cx, handle, FIND);
    assert_eq!(state(&view, cx).1, SelSide::Old);

    // A press in the right panel: the new version.
    cx.update_window(handle, |_, window, cx| {
        window.click((ids::TEXT_NEW, 2usize), cx)
    })
    .expect("window");
    cx.run_until_parked();
    press(cx, handle, FIND);
    assert_eq!(state(&view, cx).1, SelSide::New);

    cx.update(|cx| settings::update(cx, |s| s.diff_view = DiffViewMode::Unified));
    cx.run_until_parked();
    draw(cx, handle);
    assert_eq!(
        state(&view, cx),
        (true, SelSide::Unified, 1, 1),
        "unified mode searches the removed line too"
    );
}

/// The current match is highlighted; the other matches only with "Highlight all".
#[gpui_kit::test]
fn highlight_all_marks_every_match(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    select(cx, &tab, "src/lib.rs");
    draw(cx, handle);
    let view = diff_view(&tab, cx);
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    type_text(cx, handle, "line");
    let highlighted = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let tokens = *cx.tokens();
            let v = view.read(cx);
            let rows: Vec<usize> = v.search().matches().iter().map(|m| m.row).collect();
            let (mut current, mut other) = (0, 0);
            for row in rows
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
            {
                for (_, color) in v.search().row_highlights(row, SelSide::Unified, &tokens) {
                    if color == tokens.search_match_current() {
                        current += 1;
                    } else {
                        other += 1;
                    }
                }
            }
            assert!(
                v.search()
                    .row_highlights(rows[0], SelSide::Old, &tokens)
                    .is_empty(),
                "another column has no highlights"
            );
            (current, other, rows.len())
        })
    };
    let (current, other, total) = highlighted(cx);
    assert!(total > 2, "several matches");
    assert_eq!(
        (current, other),
        (1, 0),
        "only the current match without Highlight all"
    );
    cx.update_window(handle, |_, window, cx| {
        window.click(ids::SEARCH_HIGHLIGHT_ALL, cx)
    })
    .expect("window");
    cx.run_until_parked();
    assert!(cx.update(|cx| view.read(cx).search().highlight_all()));
    let (current, other, total) = highlighted(cx);
    assert_eq!(
        (current, other),
        (1, total - 1),
        "every match with Highlight all"
    );
}

/// Without a diff, Ctrl+F opens the log search, also while the commit message field has the focus (its `Input`
/// lets the shortcut through).
#[gpui_kit::test]
fn ctrl_f_without_a_diff_opens_the_log_search(cx: &mut TestAppContext) {
    let fx = modified_fixture();
    let (handle, _app, tab) = mount_fixture(cx, &fx, DEFAULT_SIZE);
    draw(cx, handle);
    let ui = cx.update(|cx| tab.read(cx).ctx().ui.clone());
    let commit_box = cx.update(|cx| tab.read(cx).views().status.read(cx).commit_box().clone());
    cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        commit_box.update(cx, |b, cx| b.focus(window, cx));
    })
    .expect("window");
    cx.run_until_parked();
    press(cx, handle, FIND);
    assert!(
        cx.update(|cx| ui.read(cx).log_search.is_some()),
        "Ctrl+F in the commit message opened the log search"
    );
    press(cx, handle, "escape");
    assert!(cx.update(|cx| ui.read(cx).log_search.is_none()));
    focus_frame(cx, handle, &tab);
    press(cx, handle, FIND);
    assert!(
        cx.update(|cx| ui.read(cx).log_search.is_some()),
        "Ctrl+F with the frame focused opened the log search"
    );
}
