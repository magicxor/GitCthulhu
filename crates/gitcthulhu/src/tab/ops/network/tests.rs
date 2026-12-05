use core::prelude::v1::test;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window};

use super::*;
use crate::backend::{
    OpOutcome, OplogEntry, PageRequest, PushRefStatus, PushedRefUpdate, RemoteBranch,
};
use crate::test_support::seed::{full, oid};
use crate::test_support::{
    DEFAULT_SIZE, Fixture, RepoSeed, TestCall, calls, mount_fixture, mount_seeded, script_op,
    toast_texts,
};

fn update(
    local: Option<&str>,
    remote_ref: &str,
    status: PushRefStatus,
    new: Option<u64>,
) -> PushedRefUpdate {
    PushedRefUpdate {
        local: local.map(full),
        remote_ref: full(remote_ref),
        old: None,
        new: new.map(oid),
        status,
        summary: String::new(),
    }
}

fn report(updates: Vec<PushedRefUpdate>) -> PushReport {
    PushReport {
        remote: "origin".to_owned(),
        url: None,
        updates,
    }
}

#[test]
fn push_rejection_marker_built_from_report() {
    let mixed = report(vec![
        update(
            Some("refs/heads/main"),
            "refs/heads/main",
            PushRefStatus::FastForward,
            Some(1),
        ),
        update(
            Some("refs/heads/feature"),
            "refs/heads/feature",
            PushRefStatus::Rejected,
            None,
        ),
        update(
            Some("refs/heads/same"),
            "refs/heads/same",
            PushRefStatus::UpToDate,
            Some(2),
        ),
    ]);
    // A rejection carries the full report: the marker keeps what reached the remote.
    let rejection = GitError::NonFastForward {
        refs: vec!["refs/heads/feature".to_owned()],
        report: mixed.clone(),
        stderr: String::new(),
    };
    let marker = marker_of(OperationKind::Push, push_title, Err(&rejection))
        .expect("the accepted update is recorded");
    assert_eq!(marker.kind, OperationKind::Push);
    assert_eq!(marker.remote, "origin");
    assert_eq!(
        marker.title, "Push main to origin/main",
        "the title names the one ref that reached the remote"
    );
    assert_eq!(
        marker.updates.len(),
        1,
        "rejected and up-to-date refs are not recorded"
    );
    assert_eq!(marker.updates[0].remote_ref, full("refs/heads/main"));
    assert_eq!(marker.updates[0].new_target, Some(oid(1)));
    assert!(!marker.updates[0].forced);

    let ok = marker_of(OperationKind::Push, push_title, Ok(&mixed)).expect("a marker");
    assert_eq!(ok.updates.len(), 1);

    let two = report(vec![
        update(
            Some("refs/heads/main"),
            "refs/heads/main",
            PushRefStatus::FastForward,
            Some(1),
        ),
        update(
            Some("refs/tags/v1"),
            "refs/tags/v1",
            PushRefStatus::New,
            Some(4),
        ),
    ]);
    let marker = marker_of(OperationKind::PushTags, push_title, Ok(&two)).expect("a marker");
    assert_eq!(marker.title, "Push to origin", "several refs: the remote");
    assert_eq!(marker.updates.len(), 2);

    let forced = report(vec![update(
        Some("refs/heads/main"),
        "refs/heads/main",
        PushRefStatus::Forced,
        Some(3),
    )]);
    let marker = marker_of(OperationKind::Push, push_title, Ok(&forced)).expect("a marker");
    assert_eq!(marker.title, "Push main to origin/main");
    assert!(marker.updates[0].forced);

    let deleted = report(vec![update(
        None,
        "refs/heads/old",
        PushRefStatus::Deleted,
        None,
    )]);
    let marker = marker_of(
        OperationKind::DeleteRemoteBranch,
        |_| "Delete origin/old".to_owned(),
        Ok(&deleted),
    )
    .expect("a deletion is recorded");
    assert_eq!(marker.updates[0].new_target, None);
    assert_eq!(marker.title, "Delete origin/old");

    let nothing = report(vec![update(
        Some("refs/heads/main"),
        "refs/heads/main",
        PushRefStatus::UpToDate,
        Some(1),
    )]);
    assert!(
        marker_of(OperationKind::Push, push_title, Ok(&nothing)).is_none(),
        "an up-to-date push leaves no marker"
    );
    let other_error = GitError::Cancelled;
    assert!(marker_of(OperationKind::Push, push_title, Err(&other_error)).is_none());
}

fn remote(name: &str) -> RemoteInfo {
    RemoteInfo {
        name: name.to_owned(),
        fetch_url: None,
        push_url: None,
        head_branch: None,
        branches: Vec::<RemoteBranch>::new(),
    }
}

#[test]
fn remote_branches_split_into_remote_and_branch() {
    let remotes = [remote("origin"), remote("team/fork"), remote("team")];
    let split = |name: &str| split_remote_branch(&remotes, &full(name));
    assert_eq!(
        split("refs/remotes/origin/feature/x"),
        Some(("origin".to_owned(), "feature/x".to_owned()))
    );
    assert_eq!(
        split("refs/remotes/team/fork/main"),
        Some(("team/fork".to_owned(), "main".to_owned())),
        "the longest known remote name wins"
    );
    assert_eq!(
        split("refs/remotes/team/main"),
        Some(("team".to_owned(), "main".to_owned()))
    );
    assert_eq!(
        split("refs/remotes/unknown/main"),
        Some(("unknown".to_owned(), "main".to_owned())),
        "an unloaded remote falls back to the first segment"
    );
    assert_eq!(split("refs/heads/main"), None, "not a remote branch");
    assert_eq!(split("refs/remotes/origin"), None);
}

#[test]
fn fetch_failures_are_summarised() {
    let mut fetched = FetchReport {
        per_remote: vec![("origin".to_owned(), Ok(())), ("fork".to_owned(), Ok(()))],
        updated_refs: 0,
    };
    assert_eq!(fetch_failure_text(&fetched), None);
    fetched.per_remote[1].1 = Err("fatal: unable to access\nmore".to_owned());
    assert_eq!(
        fetch_failure_text(&fetched).as_deref(),
        Some("Fetching fork failed: fatal: unable to access")
    );
    fetched.per_remote[0].1 = Err("fatal: nope".to_owned());
    assert_eq!(
        fetch_failure_text(&fetched).as_deref(),
        Some("Fetching failed for 2 remotes: origin, fork")
    );
}

// ----------------------------------------------------------------------------------------------------------------
// Seeded tabs (inert backend): the recovery flows ask and retry.

fn failure(error: GitError) -> Result<OpOutcome<MergeOutcomeOrRebase>, OpFailure> {
    Err(OpFailure::Git(Arc::new(error)))
}

fn pulls(tab: &Entity<RepoTab>, cx: &mut TestAppContext) -> Vec<Option<String>> {
    cx.update(|cx| {
        calls(tab, cx)
            .into_iter()
            .filter_map(|call| match call {
                TestCall::Op {
                    kind: OpKind::Pull,
                    title,
                } => Some(title),
                _ => None,
            })
            .collect()
    })
}

fn kinds(tab: &Entity<RepoTab>, cx: &mut TestAppContext) -> Vec<OpKind> {
    cx.update(|cx| {
        calls(tab, cx)
            .into_iter()
            .filter_map(|call| match call {
                TestCall::Op { kind, .. } => Some(kind),
                _ => None,
            })
            .collect()
    })
}

fn run_on<T>(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    tab: &Entity<RepoTab>,
    f: impl FnOnce(&mut RepoTab, &mut Window, &mut Context<RepoTab>) -> T,
) -> T {
    let result = cx
        .update_window(handle, |_, window, cx| {
            tab.update(cx, |t, cx| f(t, window, cx))
        })
        .expect("window");
    cx.run_until_parked();
    result
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        f(window, cx);
    })
    .expect("window");
    cx.run_until_parked();
}

fn noop_change_upstream() -> OpSpec<()> {
    OpSpec::new(OpKind::ChangeUpstream, |_| {
        Ok(OpOutcome {
            value: (),
            refresh: RefreshSet::BRANCHES,
            log: Default::default(),
            warnings: Vec::new(),
        })
    })
}

#[gpui_kit::test]
fn pull_strategy_required_asks_and_retries(cx: &mut TestAppContext) {
    let (handle, _app, tab) = mount_seeded(cx, RepoSeed::branchy(), DEFAULT_SIZE);
    cx.update(|cx| {
        script_op(
            &tab,
            cx,
            failure(GitError::PullStrategyRequired {
                stderr: "fatal: Need to specify how to reconcile divergent branches.".to_owned(),
            }),
            Duration::ZERO,
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    assert_eq!(
        pulls(&tab, cx),
        [Some("Pull main".to_owned())],
        "one pull so far, recorded as `Pull {{head}}`"
    );
    frame(cx, handle, |window, _| {
        assert!(
            window.try_find(("choice-option", 0usize)).is_some(),
            "Merge"
        );
        assert!(
            window.try_find(("choice-option", 1usize)).is_some(),
            "Rebase"
        );
        assert!(window.try_find("choice-cancel").is_some(), "Cancel");
    });
    frame(cx, handle, |window, cx| {
        window.click(("choice-option", 1usize), cx)
    });
    assert_eq!(
        pulls(&tab, cx).len(),
        2,
        "the answer runs the pull again (no error dialog, no stray toast)"
    );
    cx.update(|cx| {
        let busy = tab.read(cx).busy().is_some();
        assert!(!busy, "the retry finished");
    });
}

#[gpui_kit::test]
fn pull_strategy_cancel_does_not_retry(cx: &mut TestAppContext) {
    let (handle, _app, tab) = mount_seeded(cx, RepoSeed::branchy(), DEFAULT_SIZE);
    cx.update(|cx| {
        script_op(
            &tab,
            cx,
            failure(GitError::PullStrategyRequired {
                stderr: String::new(),
            }),
            Duration::ZERO,
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    frame(cx, handle, |window, cx| window.click("choice-cancel", cx));
    assert_eq!(
        pulls(&tab, cx).len(),
        1,
        "Cancel leaves the repository alone"
    );
}

#[gpui_kit::test]
fn no_upstream_opens_upstream_dialog(cx: &mut TestAppContext) {
    let (handle, app, tab) = mount_seeded(cx, RepoSeed::branchy(), DEFAULT_SIZE);
    cx.update(|cx| {
        script_op(
            &tab,
            cx,
            failure(GitError::NoUpstream {
                branch: Some("main".to_owned()),
                stderr: String::new(),
            }),
            Duration::ZERO,
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    frame(cx, handle, |_, _| ());
    // The Change-upstream dialog belongs to G10: until it exists its entry point answers with a toast.
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    let dialog = cx
        .update_window(handle, |_, window, cx| window.has_active_dialog(cx))
        .unwrap_or(false);
    assert!(
        toasts.iter().any(|t| t.contains("Change upstream")) || dialog,
        "the Change-upstream dialog was requested: {toasts:?}"
    );
    assert!(
        !toasts.iter().any(|t| t.contains("Pull failed")),
        "no generic error for a recoverable failure"
    );

    // Once the upstream is set (the dialog runs `set_upstream`) the pull runs again.
    run_on(cx, handle, &tab, |t, w, cx| {
        t.run_op(noop_change_upstream(), w, cx)
    });
    assert_eq!(
        kinds(&tab, cx),
        [OpKind::Pull, OpKind::ChangeUpstream, OpKind::Pull],
        "the upstream change retries the pull exactly once"
    );
    run_on(cx, handle, &tab, |t, w, cx| {
        t.run_op(noop_change_upstream(), w, cx)
    });
    assert_eq!(
        kinds(&tab, cx).len(),
        4,
        "a later upstream change does not pull again"
    );
}

/// Accepting the dialog while the tab is busy with another upstream change starts nothing: the wait ends at once,
/// so that change finishing later does not retry the pull.
#[gpui_kit::test]
fn no_upstream_wait_ends_when_the_accepted_change_is_refused(cx: &mut TestAppContext) {
    let (handle, _app, tab) = mount_seeded(cx, RepoSeed::branchy(), DEFAULT_SIZE);
    cx.update(|cx| {
        script_op(
            &tab,
            cx,
            failure(GitError::NoUpstream {
                branch: Some("main".to_owned()),
                stderr: String::new(),
            }),
            Duration::ZERO,
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    frame(cx, handle, |_, _| ());
    assert!(
        cx.update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap_or(false),
        "the Change-upstream dialog is open"
    );
    // A slow upstream change from elsewhere keeps the tab busy (its start does not end the wait).
    cx.update(|cx| {
        script_op(
            &tab,
            cx,
            Ok(OpOutcome {
                value: (),
                refresh: RefreshSet::BRANCHES,
                log: Default::default(),
                warnings: Vec::new(),
            }),
            Duration::from_millis(300),
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| {
        t.run_op(noop_change_upstream(), w, cx)
    });
    for id in [
        "upstream-remote-button",
        "upstream-remote-option-0",
        "upstream-branch-button",
        "upstream-branch-option-0",
        "dialog-primary",
    ] {
        frame(cx, handle, |window, cx| window.click(id, cx));
    }
    assert!(
        !cx.update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap_or(true),
        "accepting closed the dialog"
    );
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(
        kinds(&tab, cx),
        [OpKind::Pull, OpKind::ChangeUpstream],
        "the refused accept left nothing waiting: the other change does not retry the pull"
    );
}

#[gpui_kit::test]
fn no_upstream_wait_ends_when_something_else_runs(cx: &mut TestAppContext) {
    let (handle, _app, tab) = mount_seeded(cx, RepoSeed::branchy(), DEFAULT_SIZE);
    cx.update(|cx| {
        script_op(
            &tab,
            cx,
            failure(GitError::NoUpstream {
                branch: Some("main".to_owned()),
                stderr: String::new(),
            }),
            Duration::ZERO,
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    // The dialog was cancelled and the user fetched instead; a later upstream change is unrelated.
    run_on(cx, handle, &tab, |t, w, cx| t.fetch_all(w, cx));
    run_on(cx, handle, &tab, |t, w, cx| {
        t.run_op(noop_change_upstream(), w, cx)
    });
    assert_eq!(
        kinds(&tab, cx),
        [OpKind::Pull, OpKind::Fetch, OpKind::ChangeUpstream]
    );
}

#[gpui_kit::test]
fn push_without_upstream_asks_and_retries(cx: &mut TestAppContext) {
    let (handle, _app, tab) = mount_seeded(cx, RepoSeed::branchy(), DEFAULT_SIZE);
    cx.update(|cx| {
        script_op::<OpOutcome<PushReport>>(
            &tab,
            cx,
            Err(OpFailure::Git(Arc::new(GitError::NoUpstream {
                branch: Some("main".to_owned()),
                stderr: String::new(),
            }))),
            Duration::ZERO,
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| {
        t.push_current(false, false, w, cx)
    });
    run_on(cx, handle, &tab, |t, w, cx| {
        t.run_op(noop_change_upstream(), w, cx)
    });
    assert_eq!(
        kinds(&tab, cx),
        [OpKind::Push, OpKind::ChangeUpstream, OpKind::Push]
    );
}

#[gpui_kit::test]
fn detached_head_cannot_ask_for_an_upstream(cx: &mut TestAppContext) {
    let mut seed = RepoSeed::branchy();
    let detached = crate::backend::HeadState::Detached { target: oid(10) };
    seed.refs.head = detached.clone();
    seed.state.head = detached;
    let (handle, app, tab) = mount_seeded(cx, seed, DEFAULT_SIZE);
    cx.update(|cx| {
        script_op(
            &tab,
            cx,
            failure(GitError::NoUpstream {
                branch: None,
                stderr: String::new(),
            }),
            Duration::ZERO,
        )
    });
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert!(
        toasts.iter().any(|t| t.contains("HEAD is detached")),
        "{toasts:?}"
    );
}

#[gpui_kit::test]
fn pull_titles_and_remote_branch_requests(cx: &mut TestAppContext) {
    let (handle, app, tab) = mount_seeded(cx, RepoSeed::branchy(), DEFAULT_SIZE);
    run_on(cx, handle, &tab, |t, w, cx| {
        t.pull_from(full("refs/remotes/origin/main"), w, cx)
    });
    assert_eq!(pulls(&tab, cx), [Some("Pull main".to_owned())]);
    let started = run_on(cx, handle, &tab, |t, w, cx| {
        t.pull_from(full("refs/heads/main"), w, cx)
    });
    assert!(!started, "a local branch is not a remote branch");
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert!(
        toasts.iter().any(|t| t.contains("is not a remote branch")),
        "{toasts:?}"
    );
    let started = run_on(cx, handle, &tab, |t, w, cx| {
        t.push_branch_to(
            full("refs/heads/main"),
            full("refs/heads/other"),
            false,
            w,
            cx,
        )
    });
    assert!(!started);
}

// ----------------------------------------------------------------------------------------------------------------
// Fixtures (real git).

/// A repository with a bare `origin` (pushed `main`) and a second clone that can publish commits.
struct Remote {
    fx: Fixture,
    remote: String,
    other: String,
}

impl Remote {
    fn new() -> Self {
        let fx = Fixture::new();
        let remote = fx
            .dir
            .path()
            .join("remote.git")
            .to_string_lossy()
            .into_owned();
        let other = fx.dir.path().join("other").to_string_lossy().into_owned();
        fx.git(&["init", "-q", "--bare", "-b", "main", &remote]);
        fx.write("a.txt", "one\n");
        fx.commit_all("init");
        fx.git(&["remote", "add", "origin", &remote]);
        fx.git(&["push", "-q", "-u", "origin", "main"]);
        fx.git(&["clone", "-q", &remote, &other]);
        Self { fx, remote, other }
    }

    /// Commits a file in the other clone and pushes it.
    fn publish(&self, file: &str) {
        std::fs::write(std::path::Path::new(&self.other).join(file), "x\n").expect("write");
        self.fx.git(&["-C", &self.other, "add", "-A"]);
        self.fx.git(&[
            "-C",
            &self.other,
            "commit",
            "-q",
            "-m",
            &format!("theirs {file}"),
        ]);
        self.fx
            .git(&["-C", &self.other, "push", "-q", "origin", "main"]);
    }

    fn remote_git(&self, args: &[&str]) -> String {
        let mut full_args = vec!["--git-dir", self.remote.as_str()];
        full_args.extend_from_slice(args);
        self.fx.git(&full_args)
    }
}

fn oplog_entries(tab: &Entity<RepoTab>, cx: &mut TestAppContext) -> Vec<OplogEntry> {
    cx.update(|cx| {
        tab.read(cx)
            .ctx()
            .backend
            .handle()
            .expect("real backend")
            .oplog_list(PageRequest {
                before: None,
                limit: 50,
                include_bookkeeping: true,
            })
            .map(|p| p.entries)
            .unwrap_or_default()
    })
}

fn marker_titles(tab: &Entity<RepoTab>, cx: &mut TestAppContext) -> Vec<String> {
    let mut titles: Vec<String> = oplog_entries(tab, cx)
        .into_iter()
        .filter_map(|e| e.network.map(|n| n.title))
        .collect();
    titles.reverse();
    titles
}

#[gpui_kit::test]
fn fixture_pull_strategy_choice_rebases_a_diverged_branch(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.publish("theirs.txt");
    r.fx.write("mine.txt", "mine\n");
    r.fx.commit_all("mine");
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(
            window.try_find(("choice-option", 1usize)).is_some(),
            "a diverged pull without a configured strategy asks"
        );
    });
    assert!(
        r.fx.git(&["log", "--format=%s"])
            .lines()
            .all(|l| l != "theirs theirs.txt"),
        "nothing was integrated before the answer"
    );
    frame(cx, handle, |window, cx| {
        window.click(("choice-option", 1usize), cx)
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    let log = r.fx.git(&["log", "--format=%s"]);
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        ["mine", "theirs theirs.txt", "init"],
        "Rebase replays the local commit on top of the remote one"
    );
    assert!(
        r.fx.git(&["rev-list", "--merges", "HEAD"])
            .trim()
            .is_empty(),
        "no merge commit"
    );
    assert!(
        oplog_entries(&tab, cx)
            .iter()
            .any(|e| e.title == "Pull main"),
        "the pull is recorded as `Pull main`"
    );
}

#[gpui_kit::test]
fn fixture_remembered_pull_strategy_is_written_to_the_repository(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.publish("theirs.txt");
    r.fx.write("mine.txt", "mine\n");
    r.fx.commit_all("mine");
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    run_on(cx, handle, &tab, |t, w, cx| {
        t.retry_pull_with(
            PullRequest {
                target: None,
                mode: None,
            },
            PullMode::Merge,
            true,
            w,
            cx,
        )
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    assert_eq!(
        r.fx.git(&["config", "--local", "--get", "pull.rebase"])
            .trim(),
        "false",
        "\"Remember for this repository\" wrote pull.rebase"
    );
    assert_eq!(
        r.fx.git(&["rev-list", "--merges", "--count", "HEAD"])
            .trim(),
        "1",
        "the pull merged"
    );
    // The remembered strategy lets the next divergent pull run without asking.
    r.publish("more.txt");
    r.fx.write("mine2.txt", "mine\n");
    r.fx.commit_all("mine2");
    run_on(cx, handle, &tab, |t, w, cx| t.pull(None, w, cx));
    for _ in 0..30 {
        cx.run_until_parked();
    }
    frame(cx, handle, |window, _| {
        assert!(window.try_find(("choice-option", 0usize)).is_none());
    });
    assert_eq!(
        r.fx.git(&["rev-list", "--merges", "--count", "HEAD"])
            .trim(),
        "2"
    );
}

#[gpui_kit::test]
fn fixture_pull_from_and_fetch_remote(cx: &mut TestAppContext) {
    let r = Remote::new();
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    r.publish("theirs.txt");
    run_on(cx, handle, &tab, |t, w, cx| {
        t.fetch_remote("origin".to_owned(), w, cx)
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    let behind = r.fx.git(&["rev-list", "--count", "main..origin/main"]);
    assert_eq!(behind.trim(), "1", "the fetch updated origin/main only");
    assert_eq!(
        r.fx.git(&["rev-list", "--count", "HEAD"]).trim(),
        "1",
        "the branch itself did not move"
    );
    run_on(cx, handle, &tab, |t, w, cx| {
        t.pull_from(full("refs/remotes/origin/main"), w, cx)
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    assert_eq!(
        r.fx.git(&["log", "-1", "--format=%s"]).trim(),
        "theirs theirs.txt",
        "pulling the remote branch fast-forwarded"
    );
}

/// Pull of a branch that is not checked out: fast-forwards it without a checkout, records an undoable snapshot,
/// and a divergence fetches but leaves the branch with a warning.
#[gpui_kit::test]
fn fixture_pull_fast_forward_of_another_branch(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.fx.git(&["branch", "feature"]);
    r.fx.git(&["push", "-q", "-u", "origin", "feature"]);
    let other = r.other.as_str();
    r.fx.git(&["-C", other, "fetch", "-q", "origin"]);
    r.fx.git(&[
        "-C",
        other,
        "checkout",
        "-q",
        "-b",
        "feature",
        "origin/feature",
    ]);
    let publish_feature = |file: &str| {
        std::fs::write(std::path::Path::new(other).join(file), "x\n").expect("write");
        r.fx.git(&["-C", other, "add", "-A"]);
        r.fx.git(&["-C", other, "commit", "-q", "-m", &format!("theirs {file}")]);
        r.fx.git(&["-C", other, "push", "-q", "origin", "feature"]);
    };
    publish_feature("f.txt");
    let rev = |name: &str| r.fx.git(&["rev-parse", name]).trim().to_owned();
    let (feature_before, main_before) = (rev("feature"), rev("main"));
    let (handle, app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);

    run_on(cx, handle, &tab, |t, w, cx| {
        t.pull_fast_forward(full("refs/heads/feature"), w, cx)
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    let remote_feature = r.remote_git(&["rev-parse", "feature"]).trim().to_owned();
    assert_eq!(
        rev("feature"),
        remote_feature,
        "feature moved to the remote's tip"
    );
    assert_eq!(rev("main"), main_before, "the current branch did not move");
    assert_eq!(
        r.fx.git(&["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/main",
        "nothing was checked out"
    );
    assert!(
        oplog_entries(&tab, cx)
            .iter()
            .any(|e| e.title == "Pull feature"),
        "the pull is recorded as `Pull feature`"
    );
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert!(
        toasts
            .iter()
            .any(|t| t == "'feature' fast-forwarded to origin/feature"),
        "the toast names the upstream: {toasts:?}"
    );

    run_on(cx, handle, &tab, |t, w, cx| {
        assert!(t.undo(w, cx), "undo starts");
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    assert_eq!(rev("feature"), feature_before, "undo moves feature back");

    // Diverged: a local commit on feature (made without a checkout) and a new remote one.
    let local_commit =
        r.fx.git(&[
            "commit-tree",
            "feature^{tree}",
            "-p",
            "feature",
            "-m",
            "mine",
        ])
        .trim()
        .to_owned();
    r.fx.git(&["update-ref", "refs/heads/feature", &local_commit]);
    publish_feature("g.txt");
    run_on(cx, handle, &tab, |t, w, cx| {
        t.pull_fast_forward(full("refs/heads/feature"), w, cx)
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    assert_eq!(
        rev("feature"),
        local_commit,
        "a diverged branch stays where it was"
    );
    assert_eq!(
        rev("origin/feature"),
        r.remote_git(&["rev-parse", "feature"]).trim(),
        "the remote's commits were fetched all the same"
    );
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert!(
        toasts
            .iter()
            .any(|t| t.starts_with("'feature' and origin/feature have diverged")),
        "the divergence is explained: {toasts:?}"
    );
}

/// Push of a branch to its upstream goes to `branch.<b>.merge` on `branch.<b>.remote`, not to a name derived from
/// the remote-tracking ref (a custom fetch refspec may track `review/feature` as `origin/feature`).
#[gpui_kit::test]
fn fixture_push_branch_to_upstream_uses_the_configured_merge_ref(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.fx.git(&["branch", "feature"]);
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    run_on(cx, handle, &tab, |t, w, cx| {
        t.push_branch_to_upstream(
            full("refs/heads/feature"),
            "origin".to_owned(),
            full("refs/heads/review/feature"),
            w,
            cx,
        )
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    assert_eq!(
        r.remote_git(&["rev-parse", "review/feature"]).trim(),
        r.fx.git(&["rev-parse", "feature"]).trim(),
        "the branch was pushed to the configured merge ref"
    );
    assert!(
        r.remote_git(&["branch", "--list", "feature"])
            .trim()
            .is_empty(),
        "nothing was pushed under the local name"
    );
}

/// Waits (test and wall time) until the running operation is over: a push is a real process.
fn wait_for_op(cx: &mut TestAppContext, tab: &Entity<RepoTab>) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        if cx.update(|cx| tab.read(cx).busy().is_none()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the operation finished"
        );
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(20));
    }
}

/// A tag name that is not UTF-8 (Git allows any bytes) is refused, not converted: the lossy name would be another
/// ref (`0xff` becomes U+FFFD) and the push could delete that tag instead.
#[gpui_kit::test]
fn fixture_delete_remote_tag_refuses_a_non_utf8_name(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.fx.git(&["tag", "\u{FFFD}"]);
    r.fx.git(&["push", "-q", "origin", "refs/tags/\u{FFFD}"]);
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    let tag = FullName::try_from(bstr::BString::from(b"refs/tags/\xff".to_vec()))
        .expect("Git allows any bytes in a ref name");
    run_on(cx, handle, &tab, move |t, w, cx| {
        t.delete_remote_tag("origin".to_owned(), tag, w, cx)
    });
    wait_for_op(cx, &tab);
    assert!(
        r.remote_git(&["tag", "--list"]).contains('\u{FFFD}'),
        "the tag of the lossy name stays"
    );
    assert!(marker_titles(&tab, cx).is_empty(), "nothing was pushed");
}

/// A tag may be named like a ref of another namespace (`git tag refs/heads/feature` is `refs/tags/refs/heads/feature`).
/// Deleting it on a remote that has only the branch `feature` must not delete that branch (`git push --delete
/// refs/heads/feature` would); once the remote has the tag, the tag is deleted and the branch stays.
#[gpui_kit::test]
fn fixture_delete_remote_tag_named_like_a_branch(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.fx.git(&["branch", "feature"]);
    r.fx.git(&["push", "-q", "origin", "feature"]);
    r.fx.git(&["tag", "refs/heads/feature"]);
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    let tag = full("refs/tags/refs/heads/feature");
    let finish = |cx: &mut TestAppContext| wait_for_op(cx, &tab);
    let has_branch = || {
        r.remote_git(&["branch", "--list", "feature"])
            .contains("feature")
    };

    let t = tag.clone();
    run_on(cx, handle, &tab, move |tab, w, cx| {
        tab.delete_remote_tag("origin".to_owned(), t, w, cx)
    });
    finish(cx);
    // Git reports the deletion of a missing ref as done (with a warning): what matters is that the branch stays.
    assert!(has_branch(), "the remote has no such tag: its branch stays");

    r.fx.git(&["push", "-q", "origin", "refs/tags/refs/heads/feature"]);
    run_on(cx, handle, &tab, move |tab, w, cx| {
        tab.delete_remote_tag("origin".to_owned(), tag, w, cx)
    });
    finish(cx);
    assert!(has_branch(), "the branch named like the tag stays");
    assert!(
        r.remote_git(&["tag", "--list", "refs/heads/feature"])
            .trim()
            .is_empty(),
        "the tag is deleted"
    );
    assert_eq!(
        marker_titles(&tab, cx).last().map(String::as_str),
        Some("Delete tag 'refs/heads/feature' on origin"),
        "the marker names the tag by its short name"
    );
}

#[gpui_kit::test]
fn fixture_push_family_records_markers(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.fx.git(&["tag", "v1"]);
    r.fx.git(&["branch", "feature"]);
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    let settle = |cx: &mut TestAppContext| {
        for _ in 0..30 {
            cx.run_until_parked();
        }
    };

    run_on(cx, handle, &tab, |t, w, cx| {
        t.push_branch_to(
            full("refs/heads/feature"),
            full("refs/remotes/origin/feature"),
            false,
            w,
            cx,
        )
    });
    settle(cx);
    assert!(
        r.remote_git(&["branch", "--list", "feature"])
            .contains("feature")
    );

    run_on(cx, handle, &tab, |t, w, cx| {
        t.push_tag("origin".to_owned(), "v1".to_owned(), w, cx)
    });
    settle(cx);
    assert!(r.remote_git(&["tag", "--list", "v1"]).contains("v1"));

    run_on(cx, handle, &tab, |t, w, cx| {
        t.delete_remote_tag("origin".to_owned(), full("refs/tags/v1"), w, cx)
    });
    settle(cx);
    assert!(r.remote_git(&["tag", "--list", "v1"]).trim().is_empty());

    run_on(cx, handle, &tab, |t, w, cx| {
        t.delete_remote_branch("origin".to_owned(), "feature".to_owned(), w, cx)
    });
    settle(cx);
    assert!(
        r.remote_git(&["branch", "--list", "feature"])
            .trim()
            .is_empty()
    );

    assert_eq!(
        marker_titles(&tab, cx),
        [
            "Push feature to origin/feature",
            "Push tag 'v1' to origin",
            "Delete tag 'v1' on origin",
            "Delete origin/feature",
        ]
    );

    // Pushing what is already there records nothing.
    run_on(cx, handle, &tab, |t, w, cx| {
        t.push_current(false, false, w, cx)
    });
    settle(cx);
    assert_eq!(
        marker_titles(&tab, cx).len(),
        4,
        "an up-to-date push leaves no marker"
    );
}

#[gpui_kit::test]
fn fixture_force_push_after_amend_uses_lease(cx: &mut TestAppContext) {
    let r = Remote::new();
    r.fx.write("a.txt", "amended\n");
    r.fx.git(&["add", "-A"]);
    r.fx.git(&["commit", "-q", "--amend", "-m", "init amended"]);
    let (handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    run_on(cx, handle, &tab, |t, w, cx| {
        t.push_current(false, false, w, cx)
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    assert_eq!(
        r.remote_git(&["log", "-1", "--format=%s", "main"]).trim(),
        "init",
        "a plain push of a rewritten branch is rejected"
    );
    run_on(cx, handle, &tab, |t, w, cx| {
        t.push_current(true, false, w, cx)
    });
    for _ in 0..30 {
        cx.run_until_parked();
    }
    assert_eq!(
        r.remote_git(&["log", "-1", "--format=%s", "main"]).trim(),
        "init amended",
        "Force push (with lease) overwrites it"
    );
    assert!(
        marker_titles(&tab, cx)
            .iter()
            .any(|t| t == "Push main to origin/main"),
        "the forced push is recorded"
    );
}

// ----------------------------------------------------------------------------------------------------------------
// The background fetch (`tab::auto_fetch`) against a real remote.

/// Says whether the app's window is the active one (the background fetch is rarer while it is not).
fn window_is_active(cx: &mut TestAppContext, active: bool) {
    cx.update(|cx| {
        cx.set_global(crate::forge::ActivityOverride(std::rc::Rc::new(
            std::cell::Cell::new(active),
        )))
    });
}

/// The background fetch of the repository of `tab`.
fn background_fetch(tab: &Entity<RepoTab>, cx: &App) -> Entity<crate::tab::auto_fetch::AutoFetch> {
    tab.read(cx)
        .auto_fetch
        .clone()
        .expect("an open tab of a repository has a background fetch")
}

/// One tick of the background fetch loop of the tab's repository (a minute of the "Fetch automatically" setting).
fn background_tick(cx: &mut TestAppContext, tab: &Entity<RepoTab>) {
    cx.update(|cx| background_fetch(tab, cx).update(cx, |fetch, cx| fetch.tick(cx)));
}

fn background_fetch_runs(cx: &mut TestAppContext, tab: &Entity<RepoTab>) -> bool {
    cx.update(|cx| background_fetch(tab, cx).read(cx).running().is_some())
}

/// Waits (test and wall time) until neither the background fetch nor an operation runs: both are real processes.
fn wait_for_fetches(cx: &mut TestAppContext, tab: &Entity<RepoTab>) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        cx.run_until_parked();
        if cx.update(|cx| {
            tab.read(cx).busy().is_none() && background_fetch(tab, cx).read(cx).running().is_none()
        }) {
            // The reloads the fetch asked for.
            for _ in 0..30 {
                cx.run_until_parked();
            }
            return;
        }
        assert!(std::time::Instant::now() < deadline, "the fetches finished");
        std::thread::sleep(Duration::from_millis(20));
        cx.executor().advance_clock(Duration::from_millis(20));
    }
}

/// How many commits `main` is behind `origin/main` in the fixture's repository.
fn behind(r: &Remote) -> String {
    r.fx.git(&["rev-list", "--count", "main..origin/main"])
        .trim()
        .to_owned()
}

/// The background fetch brings the remote's commits and reloads the refs, and the user sees nothing else of it: it
/// is no operation of the tab, shows no toast and leaves `FETCH_HEAD` alone.
#[gpui_kit::test]
fn fixture_background_fetch_is_silent(cx: &mut TestAppContext) {
    window_is_active(cx, true);
    let r = Remote::new();
    let (_handle, app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    r.publish("theirs.txt");
    background_tick(cx, &tab);
    assert!(
        background_fetch_runs(cx, &tab),
        "a tab that has not fetched yet fetches at its first tick"
    );
    assert!(
        cx.update(|cx| tab.read(cx).busy().is_none()),
        "the background fetch is not an operation: no overlay, and the tab stays usable"
    );
    wait_for_fetches(cx, &tab);
    assert_eq!(behind(&r), "1", "origin/main has the published commit");
    let shown = cx.update(|cx| {
        let refs = tab.read(cx).ctx().model.read(cx).refs.value.clone();
        refs.and_then(|refs| {
            refs.remotes
                .iter()
                .flat_map(|remote| &remote.branches)
                .find(|branch| branch.name == "main")
                .map(|branch| branch.target.to_string())
        })
    });
    assert_eq!(
        shown.as_deref(),
        Some(r.fx.git(&["rev-parse", "origin/main"]).trim()),
        "the refs were reloaded, so the side panel counts the commit to pull"
    );
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert!(toasts.is_empty(), "nothing is announced: {toasts:?}");
    assert!(
        !r.fx.path().join(".git").join("FETCH_HEAD").exists(),
        "FETCH_HEAD belongs to the fetches the user runs"
    );
}

/// The setting is the interval in minutes (one tick each); 0 turns the background fetch off.
#[gpui_kit::test]
fn fixture_background_fetch_follows_the_setting(cx: &mut TestAppContext) {
    window_is_active(cx, true);
    let r = Remote::new();
    let (_handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    cx.update(|cx| crate::settings::update(cx, |s| s.auto_fetch_minutes = 0));
    r.publish("one.txt");
    background_tick(cx, &tab);
    assert!(
        !background_fetch_runs(cx, &tab),
        "switched off: nothing is fetched"
    );

    cx.update(|cx| crate::settings::update(cx, |s| s.auto_fetch_minutes = 2));
    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    assert_eq!(behind(&r), "1", "switched on: the next tick fetches");

    r.publish("two.txt");
    background_tick(cx, &tab);
    assert!(
        !background_fetch_runs(cx, &tab),
        "one minute after a fetch nothing is due yet"
    );
    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    assert_eq!(behind(&r), "2", "two minutes after it the next fetch ran");
}

/// A tab opened while the app is in the background fetches once and then at the slower pace at once: the pace is
/// read from the window at every tick, not from an activation change the tab has not seen yet.
#[gpui_kit::test]
fn fixture_background_fetch_is_rarer_in_an_inactive_window(cx: &mut TestAppContext) {
    window_is_active(cx, false);
    let r = Remote::new();
    let (_handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    r.publish("theirs.txt");
    for minute in 1..5 {
        background_tick(cx, &tab);
        assert!(
            !background_fetch_runs(cx, &tab),
            "minute {minute} in the background: nothing is due at a one-minute setting"
        );
    }
    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    assert_eq!(behind(&r), "1", "the fifth minute fetches");

    window_is_active(cx, true);
    r.publish("more.txt");
    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    assert_eq!(
        behind(&r),
        "2",
        "back in the foreground: every minute again"
    );
}

/// A remote added in a terminal is fetched by the next background fetch although the tab has not reloaded the
/// configuration: the watcher's reloads wait while the window is inactive, which is when this fetch runs alone.
#[gpui_kit::test]
fn fixture_background_fetch_sees_a_remote_added_outside_the_app(cx: &mut TestAppContext) {
    window_is_active(cx, true);
    let r = Remote::new();
    let (_handle, _app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    // No watcher in this fixture: the tab's repository still has the configuration it was opened with.
    r.fx.git(&["remote", "add", "second", &r.remote]);
    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    let fetched =
        r.fx.git(&["for-each-ref", "--format=%(refname)", "refs/remotes/second"]);
    assert!(
        fetched.contains("refs/remotes/second/main"),
        "the new remote was fetched: {fetched:?}"
    );
}

/// A remote that does not answer is nobody's problem until the user fetches: no toast, no dialog, and the tries
/// become rarer. The user's own fetch that works ends the back-off.
#[gpui_kit::test]
fn fixture_background_fetch_fails_silently_and_backs_off(cx: &mut TestAppContext) {
    window_is_active(cx, true);
    let r = Remote::new();
    let gone = r.fx.dir.path().join("gone.git");
    r.fx.git(&["remote", "set-url", "origin", &gone.to_string_lossy()]);
    let (handle, app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    let failures = |cx: &mut TestAppContext| {
        cx.update(|cx| background_fetch(&tab, cx).read(cx).cadence().failures())
    };

    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    assert_eq!(failures(cx), 1, "the remote is gone");
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert!(
        toasts.is_empty(),
        "nobody asked for this fetch, so its failure is not shown: {toasts:?}"
    );
    cx.update_window(handle, |_, window, cx| {
        assert!(
            !window.has_active_dialog(cx),
            "and there is no error dialog either"
        );
    })
    .expect("window");

    background_tick(cx, &tab);
    assert!(
        !background_fetch_runs(cx, &tab),
        "after a failure the next try waits twice as long"
    );
    background_tick(cx, &tab);
    wait_for_fetches(cx, &tab);
    assert_eq!(failures(cx), 2, "the second try failed as well");

    r.fx.git(&["remote", "set-url", "origin", &r.remote]);
    run_on(cx, handle, &tab, |t, w, cx| t.fetch_all(w, cx));
    wait_for_fetches(cx, &tab);
    assert_eq!(
        failures(cx),
        0,
        "the user's own fetch reached the remote: the back-off is over"
    );
}

/// A Fetch the user starts while the background fetch runs waits for it instead of racing it for the same
/// remote-tracking refs (the loser of that race fails with "cannot lock ref").
#[gpui_kit::test]
fn fixture_fetch_waits_for_the_background_fetch(cx: &mut TestAppContext) {
    window_is_active(cx, true);
    let r = Remote::new();
    let (handle, app, tab) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    r.publish("theirs.txt");
    background_tick(cx, &tab);
    assert!(
        cx.update_window(handle, |_, window, cx| {
            tab.update(cx, |t, cx| t.fetch_all(window, cx))
        })
        .expect("window"),
        "the user's fetch is accepted while the background fetch runs"
    );
    wait_for_fetches(cx, &tab);
    assert_eq!(behind(&r), "1", "the commit arrived");
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert_eq!(
        toasts,
        ["Fetch completed"],
        "the user's fetch succeeded after the background one"
    );
}

/// Another tab in the window of `app`, over the work tree at `path` of the fixture's repository.
fn add_worktree_tab(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    app: &Entity<crate::app_view::AppView>,
    fx: &Fixture,
    path: &std::path::Path,
) -> Entity<RepoTab> {
    use crate::tab::{PrompterMode, TabId, TabOptions};

    let undo = cx.update(|cx| crate::app::undo_settings(cx));
    let repo = crate::backend::handle::open_repo(&fx.runtime(), path, &undo)
        .expect("the linked worktree opens");
    let tab = cx
        .update_window(handle, |_, window, cx| {
            let name = repo.display_name();
            let tab = cx.new(|cx| {
                RepoTab::new(
                    TabId::next(),
                    crate::backend::handle::TabBackend::Real(Arc::new(repo)),
                    name,
                    path.to_owned(),
                    TabOptions {
                        watch: false,
                        prompter: PrompterMode::Refuse,
                        auto_fetch: false,
                    },
                    window,
                    cx,
                )
            });
            app.update(cx, |app, cx| {
                app.add_repo_tab(tab.clone(), true, window, cx)
            });
            tab.update(cx, |tab, cx| tab.reload(RefreshSet::ALL, cx));
            tab
        })
        .expect("window");
    cx.run_until_parked();
    tab
}

/// The tabs of a repository and of its linked worktree share remotes and remote-tracking refs, so they share one
/// background fetch: a tick fetches once for both, both reload, an operation of either tab waits for it, and
/// closing one of them leaves it to the other.
#[gpui_kit::test]
fn fixture_tabs_of_one_repository_share_the_background_fetch(cx: &mut TestAppContext) {
    window_is_active(cx, true);
    let r = Remote::new();
    let linked = r.fx.dir.path().join("linked");
    r.fx.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "side",
        &linked.to_string_lossy(),
    ]);
    let (handle, app, main) = mount_fixture(cx, &r.fx, DEFAULT_SIZE);
    let side = add_worktree_tab(cx, handle, &app, &r.fx, &linked);
    assert!(
        cx.update(|cx| background_fetch(&main, cx) == background_fetch(&side, cx)),
        "both work trees have the same common git dir, so their tabs have one fetch"
    );

    r.publish("theirs.txt");
    background_tick(cx, &side);
    assert!(
        background_fetch_runs(cx, &main),
        "the fetch runs for the repository, whichever tab's work tree it uses"
    );
    assert!(
        cx.update_window(handle, |_, window, cx| {
            main.update(cx, |t, cx| t.fetch_all(window, cx))
        })
        .expect("window"),
        "a Fetch in the other tab is accepted and waits for it"
    );
    wait_for_fetches(cx, &main);
    assert_eq!(behind(&r), "1", "the commit arrived");
    let toasts = cx.update(|cx| toast_texts(&app, cx));
    assert!(
        toasts.iter().all(|toast| toast == "Fetch completed"),
        "the user's fetch did not lose a race for the refs: {toasts:?}"
    );
    let shown_in = |tab: &Entity<RepoTab>, cx: &mut TestAppContext| {
        cx.update(|cx| {
            let refs = tab.read(cx).ctx().model.read(cx).refs.value.clone();
            refs.and_then(|refs| {
                refs.remotes
                    .iter()
                    .flat_map(|remote| &remote.branches)
                    .find(|branch| branch.name == "main")
                    .map(|branch| branch.target.to_string())
            })
        })
    };
    let fetched = r.fx.git(&["rev-parse", "origin/main"]).trim().to_owned();
    assert_eq!(
        shown_in(&side, cx).as_deref(),
        Some(fetched.as_str()),
        "the tab of the linked worktree reloaded its refs as well"
    );

    cx.update(|cx| side.update(cx, |tab, cx| tab.close(cx)));
    r.publish("more.txt");
    background_tick(cx, &main);
    wait_for_fetches(cx, &main);
    assert_eq!(
        behind(&r),
        "2",
        "the remaining tab keeps the fetch after the other one was closed"
    );
}
