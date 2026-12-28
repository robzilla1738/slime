//! Force the interval between timer delivery and the receiver's next poll.
use slime_tasks::{Chan, RecvWaitState, SendWaitOutcome, SendWaitState, TaskId};

#[test]
fn committed_timeout_precedes_later_message_or_close() {
    let receiver = TaskId(1);
    let sender = TaskId(2);
    for rendezvous in [false, true] {
        for close in [false, true] {
            let ch = if rendezvous {
                Chan::rendezvous("ordering")
            } else {
                Chan::new(1, "ordering").expect("capacity one is valid")
            };
            assert!(matches!(
                ch.poll_recv_wait(receiver, Some(10), 9, false),
                RecvWaitState::Pending
            ));
            assert_eq!(ch.expire_waiters(10), [receiver]);
            if close {
                ch.close(None);
            } else {
                let state = ch.poll_send_wait(sender, 42, None, 11, false);
                if rendezvous {
                    assert!(matches!(state, SendWaitState::Pending));
                } else {
                    assert!(matches!(state, SendWaitState::Ok));
                }
            }
            assert!(matches!(
                ch.poll_recv_wait_sequenced(receiver, Some(10), 12, false),
                (RecvWaitState::TimedOut, 0)
            ));
            // A fresh poll still observes immediate readiness before its deadline.
            let next = ch.poll_recv_wait(receiver, Some(12), 12, false);
            if close {
                assert!(matches!(next, RecvWaitState::Closed));
            } else {
                assert!(matches!(next, RecvWaitState::Item(42)));
                if rendezvous {
                    assert!(matches!(
                        ch.take_send_wait_outcome(sender),
                        Some(SendWaitOutcome::Ok)
                    ));
                }
                assert!(matches!(
                    ch.poll_recv_wait(receiver, Some(12), 12, false),
                    RecvWaitState::TimedOut
                ));
            }
        }
    }
}
