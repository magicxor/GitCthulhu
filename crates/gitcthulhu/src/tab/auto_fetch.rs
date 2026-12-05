//! The background fetch of a repository (the "Fetch automatically" setting): every few minutes all remotes are
//! fetched as the toolbar's Fetch does, but unattended. There is no processing overlay, no toast and no prompt (a
//! remote that needs an answer fails silently and is asked again later), and `FETCH_HEAD` stays the user's. The refs
//! are reloaded when one moved, which is what updates the ahead/behind counts of the side panel.
//!
//! There is one fetch per repository, not per tab: a repository and its linked worktrees share their remotes and
//! remote-tracking refs, so their tabs share one [`AutoFetch`], found by the common git dir.
//!
//! The fetch is not an operation of a tab (`run_op`): local operations run next to it as they run next to a
//! `git fetch` in a terminal. Operations that move remote-tracking refs themselves
//! ([`OpKind::updates_remote_refs`](super::ops::OpKind::updates_remote_refs)) wait for it to end, for at most
//! [`OPERATION_WAITS`] before they stop it, and it does not start while a tab of the repository runs an operation.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::{Either, Shared, select};
use gpui_kit::{App, AppContext as _, Context, Entity, EntityId, Global, Task, WeakEntity};

use super::RepoTab;
use super::ops::network::fetch_options;
use crate::backend::handle::TabBackend;
use crate::backend::{
    CancelToken, FetchOptions, FetchTarget, GitErrorKind, OpContext, RefreshSet, git,
};

/// The time between two looks at the cadence: the unit of the setting.
pub const TICK: Duration = Duration::from_secs(60);
/// The first look after the repository was opened.
pub const FIRST_TICK: Duration = Duration::from_secs(3);
/// While the app's window is inactive the fetch runs this many times less often.
pub const INACTIVE_EVERY: u32 = 5;
/// A fetch that keeps failing (offline, credentials needed) waits at most this many times longer.
pub const MAX_BACKOFF: u32 = 8;
/// How long an operation waits for a running background fetch before it stops it.
pub const OPERATION_WAITS: Duration = Duration::from_secs(10);

/// When the next background fetch is due. Counts ticks, so the cadence is tested without a clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cadence {
    /// Ticks since the last fetch started; `None` before the first one.
    waited: Option<u32>,
    /// Fetches in a row that reached no remote.
    failures: u32,
}

impl Cadence {
    /// One tick: whether a fetch is due. `minutes` is the setting (0 = never); a repository that has not been
    /// fetched yet is due at once.
    pub fn tick(&mut self, minutes: u32, window_active: bool) -> bool {
        if minutes == 0 {
            // Switched off: switching it on again fetches at the next tick.
            *self = Cadence::default();
            return false;
        }
        let Some(waited) = &mut self.waited else {
            return true;
        };
        *waited = waited.saturating_add(1);
        let less_often = if window_active { 1 } else { INACTIVE_EVERY };
        let backoff = 1u32
            .checked_shl(self.failures)
            .map_or(MAX_BACKOFF, |factor| factor.min(MAX_BACKOFF));
        *waited >= minutes.saturating_mul(less_often).saturating_mul(backoff)
    }

    /// A background fetch started: the wait starts over.
    pub fn started(&mut self) {
        self.waited = Some(0);
    }

    /// A background fetch reached a remote.
    pub fn succeeded(&mut self) {
        self.failures = 0;
    }

    /// A background fetch reached no remote: the next one waits twice as long, up to [`MAX_BACKOFF`] times the
    /// setting.
    pub fn failed(&mut self) {
        self.failures = self.failures.saturating_add(1);
    }

    /// The user's own Fetch or Pull worked: the remote answers (again) and there is nothing new to fetch for a
    /// whole interval.
    pub fn user_fetched(&mut self) {
        self.started();
        self.succeeded();
    }

    /// Fetches in a row that reached no remote.
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

/// How a background fetch ended.
#[derive(Clone, Debug)]
pub(crate) enum Ended {
    /// At least one remote answered; `refresh` is what to reload (empty when no ref moved).
    Fetched { refresh: RefreshSet },
    /// No remote answered.
    Failed(String),
    /// It was stopped: the last tab of the repository was closed, or an operation would not wait any longer.
    Cancelled,
}

/// A running background fetch, for an operation that waits for it.
pub(crate) type Running = Shared<Task<Ended>>;

/// The background fetch of one repository, shared by the tabs of all its work trees.
#[derive(Default)]
pub struct AutoFetch {
    cadence: Cadence,
    /// The open tabs of the repository: the fetch runs in the repository of one of them, does not start while
    /// one of them runs an operation, and all of them reload after it.
    tabs: Vec<WeakEntity<RepoTab>>,
    /// The tick loop.
    ticker: Option<Task<()>>,
    /// The fetch in flight: its cancel token, the fetch and the task that applies its end.
    running: Option<(CancelToken, Running, Task<()>)>,
}

/// The background fetches of the open repositories, by common git dir.
#[derive(Default)]
struct Registry(HashMap<PathBuf, WeakEntity<AutoFetch>>);

impl Global for Registry {}

/// The background fetch of the repository behind `backend`, shared with the other tabs of that repository and of
/// its linked worktrees, with `tab` added to it. `ticking` starts its loop if it does not run yet
/// (`TabOptions::auto_fetch`). `None` for a tab without a repository (the inert test backend).
pub(crate) fn attach(
    backend: &TabBackend,
    tab: WeakEntity<RepoTab>,
    ticking: bool,
    cx: &mut App,
) -> Option<Entity<AutoFetch>> {
    let repository = backend.repo()?.common_dir().to_owned();
    let registry = cx.default_global::<Registry>();
    registry.0.retain(|_, fetch| fetch.upgrade().is_some());
    let fetch = match registry.0.get(&repository).and_then(WeakEntity::upgrade) {
        Some(fetch) => fetch,
        None => {
            let fetch = cx.new(|_| AutoFetch::default());
            cx.default_global::<Registry>()
                .0
                .insert(repository, fetch.downgrade());
            fetch
        }
    };
    fetch.update(cx, |fetch, cx| {
        fetch.tabs.push(tab);
        if ticking {
            fetch.start_ticking(cx);
        }
    });
    Some(fetch)
}

/// Gets the background fetch `fetch` out of the way of an operation that moves the same refs: waits for it to end
/// and, once `patience` is over, stops it through `stop` and waits until it is gone. A fetch that stalls or
/// downloads for minutes must not hold up what the user started, least of all an operation that cannot be
/// cancelled. `false` when `cancel` fired first: the waiting operation was cancelled and must not start.
pub(crate) async fn out_of_the_way(
    mut fetch: impl Future + Unpin,
    stop: &CancelToken,
    cancel: &CancelToken,
    patience: impl Future + Unpin,
) -> bool {
    let mut cancelled = std::pin::pin!(cancel.cancelled());
    match select(select(&mut fetch, &mut cancelled), patience).await {
        Either::Left((Either::Left(_), _)) => return true,
        Either::Left((Either::Right(_), _)) => return false,
        Either::Right(_) => {}
    }
    stop.cancel();
    matches!(select(fetch, cancelled).await, Either::Left(_))
}

impl AutoFetch {
    /// The fetch in flight, if any, and the token that stops it.
    pub(crate) fn running(&self) -> Option<(Running, CancelToken)> {
        self.running
            .as_ref()
            .map(|(stop, fetch, _)| (fetch.clone(), stop.clone()))
    }

    /// When the next fetch is due.
    #[cfg(test)]
    pub(crate) fn cadence(&self) -> &Cadence {
        &self.cadence
    }

    /// The user's own Fetch or Pull worked in a tab of the repository ([`Cadence::user_fetched`]).
    pub(crate) fn user_fetched(&mut self) {
        self.cadence.user_fetched();
    }

    /// A tab of the repository was closed. The last one takes the loop with it, and a fetch in flight is cancelled
    /// like a cancellable operation.
    pub(crate) fn detach(&mut self, tab: EntityId) {
        self.tabs.retain(|other| other.entity_id() != tab);
        if self.tabs.is_empty() {
            self.ticker = None;
            if let Some((cancel, ..)) = self.running.take() {
                cancel.cancel();
            }
        }
    }

    fn start_ticking(&mut self, cx: &mut Context<Self>) {
        // QA runs stay in their sandbox and wait for an idle app.
        #[cfg(feature = "qa")]
        if crate::qa::active() {
            return;
        }
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_TICK).await;
            while this.update(cx, |fetch, cx| fetch.tick(cx)).is_ok() {
                cx.background_executor().timer(TICK).await;
            }
        }));
    }

    /// One tick of the loop: fetches all remotes in the background when a fetch is due. A due fetch that cannot
    /// start now (an operation of one of the tabs or the previous fetch is still running) stays due for the next
    /// tick.
    pub(crate) fn tick(&mut self, cx: &mut Context<Self>) {
        let tabs: Vec<Entity<RepoTab>> = self.tabs.iter().filter_map(WeakEntity::upgrade).collect();
        // Any work tree of the repository will do: the remotes and their refs are in the common git dir.
        let Some(handle) = tabs
            .iter()
            .find_map(|tab| tab.read(cx).ctx().backend.handle().cloned())
        else {
            return;
        };
        let minutes = crate::settings::get_or_default(cx).auto_fetch_minutes;
        // Asked at every tick, not remembered: a tab opened while the app is in the background has seen no
        // activation change yet.
        let window_active = crate::forge::window_active(cx);
        if !self.cadence.tick(minutes, window_active)
            || self.running.is_some()
            || tabs.iter().any(|tab| tab.read(cx).busy().is_some())
        {
            return;
        }
        self.cadence.started();
        let cancel = CancelToken::new();
        let ctx = OpContext::silent(cancel.clone());
        let fetch = cx
            .background_spawn(async move {
                // The remotes are read from the repository's cached configuration, and the watcher's reloads of
                // it wait while the window is inactive, which is when this fetch runs alone: a remote that was
                // added or renamed in a terminal meanwhile must not be missed.
                if let Err(error) = crate::backend::loaders::reload_config(&handle.repo) {
                    tracing::debug!("the background fetch uses the cached configuration: {error}");
                }
                let opts = FetchOptions {
                    write_fetch_head: false,
                    ..fetch_options(FetchTarget::All)
                };
                match git::network::fetch(&handle.repo, &ctx, &opts) {
                    Ok(outcome) => {
                        for (remote, result) in &outcome.value.per_remote {
                            if let Err(error) = result {
                                tracing::debug!("background fetch of {remote} failed: {error}");
                            }
                        }
                        Ended::Fetched {
                            refresh: if outcome.value.updated_refs > 0 {
                                outcome.refresh
                            } else {
                                RefreshSet::empty()
                            },
                        }
                    }
                    Err(error) if error.kind() == GitErrorKind::Cancelled => Ended::Cancelled,
                    Err(error) => {
                        Ended::Failed(format!("{}: {error}", handle.repo.common_dir().display()))
                    }
                }
            })
            .shared();
        let ended = fetch.clone();
        let tell = cx.spawn(async move |this, cx| {
            let ended = ended.await;
            this.update(cx, |fetch, cx| fetch.ended(ended, cx)).ok();
        });
        self.running = Some((cancel, fetch, tell));
    }

    fn ended(&mut self, ended: Ended, cx: &mut Context<Self>) {
        self.running = None;
        match ended {
            Ended::Fetched { refresh } => {
                self.cadence.succeeded();
                for tab in self.tabs.iter().filter_map(WeakEntity::upgrade) {
                    // As after a watcher event: an inactive window reloads when it is activated again.
                    tab.update(cx, |tab, cx| tab.reload_from_watcher(refresh, cx));
                }
            }
            Ended::Failed(error) => {
                // One line per streak of failures, not one per tick.
                if self.cadence.failures() == 0 {
                    tracing::warn!("the background fetch failed in {error}");
                }
                self.cadence.failed();
            }
            Ended::Cancelled => {}
        }
    }
}

#[cfg(test)]
mod tests;
