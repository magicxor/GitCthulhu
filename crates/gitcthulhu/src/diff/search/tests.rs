use core::prelude::v1::test;

use std::ops::Range;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, Hsla, Modifiers, TestAppContext};

use super::{Needle, SearchMatch, find_matches, side_for, step_wrapping};
use crate::backend::{CancelToken, DiffTarget, RelaPath};
use crate::diff::model::{DiffMode, build_doc};
use crate::diff::rows::highlights;
use crate::diff::selection::SelSide;
use crate::diff::{DiffView, ids};
use crate::settings::{self, DiffViewMode};
use crate::tab::RepoTab;
use crate::tab::ui::{CloseableView, FileList};
use crate::test_support::{DEFAULT_SIZE, Fixture, mount_fixture};
use crate::theme::ActiveTokens as _;

/// The find shortcut (`secondary-f`) on this platform.
const FIND: &str = if cfg!(target_os = "macos") {
    "cmd-f"
} else {
    "ctrl-f"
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

fn unstaged_doc(fx: &Fixture, mode: DiffMode) -> crate::diff::model::DiffDoc {
    let rt = fx.runtime();
    let undo = crate::backend::handle::UndoSettings {
        enabled: false,
        ..crate::backend::handle::UndoSettings::default()
    };
    let handle = crate::backend::handle::open_repo(&rt, fx.path(), &undo).expect("open");
    let target = DiffTarget::Unstaged {
        path: RelaPath::from("src/lib.rs"),
        previous_path: None,
    };
    let diff = crate::backend::diff::file_diff(&handle.repo, &target, false, &CancelToken::new())
        .expect("diff");
    build_doc(std::sync::Arc::new(diff), mode, 1, &CancelToken::new())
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
    let unified = unstaged_doc(&fx, DiffMode::Unified);
    let found = find_matches(&unified, SelSide::Unified, "five");
    assert_eq!(
        texts(&unified, &found),
        ["FIVE"],
        "the added line matches; the removed 'line 5' does not contain 'five'"
    );
    let found = find_matches(&unified, SelSide::Unified, "line 5");
    assert_eq!(
        found.len(),
        1,
        "the removed line is searched in unified mode too"
    );
    assert!(
        find_matches(&unified, SelSide::Unified, "line 20").is_empty(),
        "lines outside the hunks are not shown, so not searched"
    );
    assert!(
        find_matches(&unified, SelSide::Unified, "").is_empty(),
        "an empty query matches nothing"
    );

    let split = unstaged_doc(&fx, DiffMode::Split);
    assert_eq!(
        find_matches(&split, SelSide::Old, "changed").len(),
        0,
        "the old version has no 'changed'"
    );
    let new = find_matches(&split, SelSide::New, "changed");
    assert_eq!(new.len(), 2, "both changed lines are in the new version");
    assert_eq!(find_matches(&split, SelSide::Old, "line 5").len(), 1);
    assert_eq!(find_matches(&split, SelSide::New, "line 5").len(), 0);
    // Context lines are in both versions.
    assert_eq!(
        find_matches(&split, SelSide::Old, "line 8").len(),
        1,
        "a context line"
    );
    assert_eq!(
        find_matches(&split, SelSide::New, "line 8").len(),
        1,
        "a context line"
    );
    assert!(
        new.windows(2).all(|w| w[0].row < w[1].row),
        "matches are ordered by row"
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
            window.try_find(ids::SEARCH_BAR).is_some(),
            "the bar is shown"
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
