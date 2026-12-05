use core::prelude::v1::test;

use futures::channel::oneshot;
use futures::executor::block_on;
use futures::future::{pending, ready};

use super::*;

/// Ticks from the start of a fetch until the next one is due.
fn ticks_until_due(cadence: &mut Cadence, minutes: u32, window_active: bool) -> u32 {
    cadence.started();
    (1..=1000)
        .find(|_| cadence.tick(minutes, window_active))
        .expect("a fetch is due some time")
}

#[test]
fn first_fetch_is_due_at_once_then_every_interval() {
    let mut cadence = Cadence::default();
    assert!(
        cadence.tick(3, true),
        "a tab that has not fetched yet is due at its first tick"
    );
    cadence.started();
    assert!(!cadence.tick(3, true), "one minute after the fetch");
    assert!(!cadence.tick(3, true), "two minutes after it");
    assert!(cadence.tick(3, true), "the three minutes are over");
    assert!(
        cadence.tick(3, true),
        "a due fetch that could not start stays due"
    );
    cadence.started();
    assert!(
        !cadence.tick(3, true),
        "the wait starts over with the fetch"
    );
}

#[test]
fn inactive_window_fetches_less_often() {
    let mut cadence = Cadence::default();
    assert_eq!(
        ticks_until_due(&mut cadence, 1, true),
        1,
        "every minute while the window is active"
    );
    assert_eq!(
        ticks_until_due(&mut cadence, 1, false),
        INACTIVE_EVERY,
        "every fifth minute while nobody looks"
    );
    assert_eq!(ticks_until_due(&mut cadence, 2, false), 2 * INACTIVE_EVERY);
}

#[test]
fn zero_minutes_turns_it_off() {
    let mut cadence = Cadence::default();
    cadence.started();
    for _ in 0..100 {
        assert!(!cadence.tick(0, true), "off: never due");
    }
    assert!(
        cadence.tick(5, true),
        "switched on again: due at the next tick"
    );
}

#[test]
fn failures_back_off_up_to_the_cap() {
    let mut cadence = Cadence::default();
    assert_eq!(ticks_until_due(&mut cadence, 1, true), 1);
    cadence.failed();
    assert_eq!(
        ticks_until_due(&mut cadence, 1, true),
        2,
        "one failure: twice as long"
    );
    cadence.failed();
    assert_eq!(ticks_until_due(&mut cadence, 1, true), 4);
    cadence.failed();
    assert_eq!(ticks_until_due(&mut cadence, 1, true), 8);
    for _ in 0..100 {
        cadence.failed();
    }
    assert_eq!(
        ticks_until_due(&mut cadence, 1, true),
        MAX_BACKOFF,
        "a remote that stays away is asked every eighth interval, not never"
    );
    cadence.succeeded();
    assert_eq!(
        ticks_until_due(&mut cadence, 1, true),
        1,
        "a fetch that worked ends the back-off"
    );

    cadence.failed();
    cadence.failed();
    cadence.user_fetched();
    assert_eq!(cadence.failures(), 0, "the user's own fetch worked");
    assert!(
        !cadence.tick(2, true),
        "and nothing is due right after the user's fetch"
    );
    assert!(cadence.tick(2, true), "but one interval later");
}

#[test]
fn an_operation_waits_for_the_fetch_or_for_its_own_cancel() {
    let (stop, cancel) = (CancelToken::new(), CancelToken::new());
    let (ended, fetch) = oneshot::channel::<()>();
    ended.send(()).expect("the receiver is alive");
    assert!(
        block_on(out_of_the_way(fetch, &stop, &cancel, pending::<()>())),
        "the fetch ended: the operation starts"
    );
    assert!(!stop.is_cancelled(), "a fetch that ended is not stopped");

    // The sender stays alive: this fetch does not end.
    let (_running, fetch) = oneshot::channel::<()>();
    cancel.cancel();
    assert!(
        !block_on(out_of_the_way(fetch, &stop, &cancel, pending::<()>())),
        "cancelled while waiting: the operation does not start"
    );
    assert!(
        !stop.is_cancelled(),
        "and the background fetch it waited for goes on"
    );
}

#[test]
fn an_operation_stops_a_fetch_that_outlasts_its_patience() {
    let (stop, cancel) = (CancelToken::new(), CancelToken::new());
    // A fetch that never ends by itself (a stalled connection): it is over only once it was stopped.
    let stalled = Box::pin(stop.cancelled());
    assert!(
        block_on(out_of_the_way(stalled, &stop, &cancel, ready(()))),
        "the operation starts once the stopped fetch is gone"
    );
    assert!(
        stop.is_cancelled(),
        "the fetch was stopped when the patience was over"
    );
}
