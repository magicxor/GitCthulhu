//! The background fetch of a tab (the "Fetch automatically" setting): every few minutes all remotes are fetched as
//! the toolbar's Fetch does, but unattended. There is no processing overlay, no toast and no prompt (a remote that
//! needs an answer fails silently and is asked again later), and `FETCH_HEAD` stays the user's. The refs are
//! reloaded when one moved, which is what updates the ahead/behind counts of the side panel.
//!
//! The fetch is not an operation of the tab (`run_op`): local operations run next to it as they run next to a
//! `git fetch` in a terminal. Operations that move remote-tracking refs themselves
//! ([`OpKind::updates_remote_refs`](super::ops::OpKind::updates_remote_refs)) wait for it to end, and it does not
//! start while an operation runs.

use std::future::Future;
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::{Either, Shared, select};
use gpui_kit::{AppContext as _, Context, Task};

use super::RepoTab;
use super::ops::network::fetch_options;
use crate::backend::{
    CancelToken, FetchOptions, FetchTarget, GitErrorKind, OpContext, RefreshSet, git,
};

/// The time between two looks at the cadence: the unit of the setting.
pub const TICK: Duration = Duration::from_secs(60);
/// The first look after the tab was opened.
pub const FIRST_TICK: Duration = Duration::from_secs(3);
/// While the app's window is inactive the fetch runs this many times less often.
pub const INACTIVE_EVERY: u32 = 5;
/// A fetch that keeps failing (offline, credentials needed) waits at most this many times longer.
pub const MAX_BACKOFF: u32 = 8;

/// When the next background fetch is due. Counts ticks, so the cadence is tested without a clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cadence {
    /// Ticks since the last fetch started; `None` before the first one.
    waited: Option<u32>,
    /// Fetches in a row that reached no remote.
    failures: u32,
}

impl Cadence {
    /// One tick: whether a fetch is due. `minutes` is the setting (0 = never); a tab that has not fetched yet is
    /// due at once.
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
    /// The tab was closed.
    Cancelled,
}

/// A running background fetch, for an operation that waits for it.
pub(crate) type Running = Shared<Task<Ended>>;

/// The background fetch state of a tab.
#[derive(Default)]
pub struct AutoFetch {
    pub(crate) cadence: Cadence,
    /// The tick loop.
    ticker: Option<Task<()>>,
    /// The fetch in flight: its cancel token, the fetch and the task that tells the tab how it ended.
    running: Option<(CancelToken, Running, Task<()>)>,
}

impl AutoFetch {
    /// The fetch in flight, if any.
    pub(crate) fn running(&self) -> Option<Running> {
        self.running.as_ref().map(|(_, fetch, _)| fetch.clone())
    }
}

/// Waits for the background fetch `fetch` to end. `false` when `cancel` fired first: the operation that waits was
/// cancelled and must not start.
pub(crate) async fn ended_before_cancel(fetch: impl Future + Unpin, cancel: &CancelToken) -> bool {
    let cancelled = std::pin::pin!(cancel.cancelled());
    matches!(select(fetch, cancelled).await, Either::Left(_))
}

impl RepoTab {
    /// Starts the tick loop of a new tab (`TabOptions::auto_fetch`).
    pub(crate) fn start_auto_fetch(&mut self, cx: &mut Context<Self>) {
        // QA runs stay in their sandbox and wait for an idle app.
        #[cfg(feature = "qa")]
        if crate::qa::active() {
            return;
        }
        self.auto_fetch.ticker = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FIRST_TICK).await;
            while this.update(cx, |tab, cx| tab.auto_fetch_tick(cx)).is_ok() {
                cx.background_executor().timer(TICK).await;
            }
        }));
    }

    /// The tab was closed: no more ticks, and a fetch in flight is cancelled like a cancellable operation.
    pub(crate) fn stop_auto_fetch(&mut self) {
        self.auto_fetch.ticker = None;
        if let Some((cancel, ..)) = self.auto_fetch.running.take() {
            cancel.cancel();
        }
    }

    /// One tick of the loop: fetches all remotes in the background when a fetch is due. A due fetch that cannot
    /// start now (an operation or the previous fetch is still running) stays due for the next tick.
    pub(crate) fn auto_fetch_tick(&mut self, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        let minutes = crate::settings::get_or_default(cx).auto_fetch_minutes;
        // Asked at every tick, not remembered: a tab opened while the app is in the background has seen no
        // activation change yet.
        let window_active = crate::forge::window_active(cx);
        if !self.auto_fetch.cadence.tick(minutes, window_active)
            || self.busy.is_some()
            || self.auto_fetch.running.is_some()
        {
            return;
        }
        let Some(handle) = self.ctx.backend.handle().cloned() else {
            return;
        };
        self.auto_fetch.cadence.started();
        let cancel = CancelToken::new();
        let ctx = OpContext::silent(cancel.clone());
        let fetch = cx
            .background_spawn(async move {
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
                    Err(error) => Ended::Failed(error.to_string()),
                }
            })
            .shared();
        let ended = fetch.clone();
        let tell = cx.spawn(async move |this, cx| {
            let ended = ended.await;
            this.update(cx, |tab, cx| tab.auto_fetch_ended(ended, cx))
                .ok();
        });
        self.auto_fetch.running = Some((cancel, fetch, tell));
    }

    fn auto_fetch_ended(&mut self, ended: Ended, cx: &mut Context<Self>) {
        self.auto_fetch.running = None;
        match ended {
            Ended::Fetched { refresh } => {
                self.auto_fetch.cadence.succeeded();
                // As after a watcher event: an inactive window reloads when it is activated again.
                self.reload_from_watcher(refresh, cx);
            }
            Ended::Failed(error) => {
                // One line per streak of failures, not one per tick.
                if self.auto_fetch.cadence.failures() == 0 {
                    tracing::warn!(
                        "the background fetch of {} failed: {error}",
                        self.path().display()
                    );
                }
                self.auto_fetch.cadence.failed();
            }
            Ended::Cancelled => {}
        }
    }
}

#[cfg(test)]
mod tests;
