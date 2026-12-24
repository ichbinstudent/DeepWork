use super::{Epoll, EventFd};

#[test]
fn eventfd_notify_wait_and_drain() {
    let epoll = Epoll::new().expect("epoll_create1 should succeed");
    let wake = EventFd::new().expect("eventfd should succeed");
    let token = 0x1234_5678u64;

    epoll
        .add(wake.as_raw_fd(), libc::EPOLLIN as u32, token)
        .expect("epoll_ctl ADD should succeed");

    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 4];

    // Draining an empty non-blocking eventfd returns immediately.
    wake.drain();
    assert_eq!(epoll.wait(&mut events, 0).expect("wait should succeed"), 0);

    // Notifying wakes epoll_wait with the registered token.
    wake.notify();
    let ready = epoll.wait(&mut events, 100).expect("wait should succeed");
    assert_eq!(ready, 1);
    let got_token = events[0].u64;
    let got_events = events[0].events;
    assert_eq!(got_token, token);
    assert_ne!(got_events & (libc::EPOLLIN as u32), 0);

    // Draining clears readiness.
    wake.drain();
    assert_eq!(epoll.wait(&mut events, 0).expect("wait should succeed"), 0);
}

#[test]
fn eventfd_try_clone_shares_wakeup_state() {
    let epoll = Epoll::new().expect("epoll_create1 should succeed");
    let wake = EventFd::new().expect("eventfd should succeed");
    let wake_dup = wake.try_clone().expect("try_clone should succeed");
    assert_ne!(wake.as_raw_fd(), wake_dup.as_raw_fd());

    let token = wake_dup.as_raw_fd() as u64;
    epoll
        .add(wake_dup.as_raw_fd(), libc::EPOLLIN as u32, token)
        .expect("epoll_ctl ADD should succeed");

    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 4];
    assert_eq!(epoll.wait(&mut events, 0).expect("wait should succeed"), 0);

    // Notify on the original handle; the cloned handle registered with epoll becomes readable.
    wake.notify();
    let ready = epoll.wait(&mut events, 100).expect("wait should succeed");
    assert_eq!(ready, 1);
    let got_token = events[0].u64;
    assert_eq!(got_token, token);

    // Drain on the cloned handle; readiness is cleared.
    wake_dup.drain();
    assert_eq!(epoll.wait(&mut events, 0).expect("wait should succeed"), 0);
}

#[test]
fn epoll_modify_and_delete() {
    let epoll = Epoll::new().expect("epoll_create1 should succeed");
    let wake = EventFd::new().expect("eventfd should succeed");

    epoll
        .add(wake.as_raw_fd(), libc::EPOLLIN as u32, 1)
        .expect("epoll_ctl ADD should succeed");
    epoll
        .modify(wake.as_raw_fd(), libc::EPOLLIN as u32, 2)
        .expect("epoll_ctl MOD should succeed");

    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 4];
    wake.notify();
    let ready = epoll.wait(&mut events, 100).expect("wait should succeed");
    assert_eq!(ready, 1);
    let got_token = events[0].u64;
    assert_eq!(got_token, 2);

    epoll.delete(wake.as_raw_fd());
    wake.notify();
    assert_eq!(epoll.wait(&mut events, 0).expect("wait should succeed"), 0);
}
