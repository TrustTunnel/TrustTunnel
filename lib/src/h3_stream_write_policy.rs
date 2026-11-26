//! Gates for an HTTP/3 stream body write and its write-FIN.
//!
//! A body after a FIN, a second FIN, or a FIN after peer `STOP_SENDING` changes
//! the stream's final size. The peer then closes the whole QUIC connection.

/// Whether a body write may call H3 `send_body(..., fin=false)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyWriteGate {
    /// Proceed with the body write under the H3 and QUIC locks.
    Allow,
    /// FIN is queued or done, or the peer sent `STOP_SENDING`.
    RefuseClosed,
}

/// Whether `try_h3_write_fin` may call H3 `send_body([], true)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteFinGate {
    /// Write side already finished. Do not send another FIN.
    Skip,
    /// Send the FIN, or queue it when the stream has no capacity.
    Attempt,
}

/// What a failed body write does to the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyWriteErrorAction {
    /// Capacity. The stream stays open.
    RetryLater,
    /// Peer stop, final size, or a finished local send. Do not send a FIN after this.
    RetireNoFurtherFin { peer_stop_sending: bool },
    /// Unexpected failure.
    Fatal,
}

/// Flags are read again under the H3 and QUIC locks that cover `send_body`.
pub fn gate_body_write(fin_pending: bool, fin_done: bool, peer_stopped: bool) -> BodyWriteGate {
    if fin_pending || fin_done || peer_stopped {
        BodyWriteGate::RefuseClosed
    } else {
        BodyWriteGate::Allow
    }
}

/// After peer `STOP_SENDING`, do not send an empty DATA frame with FIN.
pub fn gate_write_fin(fin_done: bool, peer_stopped: bool) -> WriteFinGate {
    if fin_done || peer_stopped {
        WriteFinGate::Skip
    } else {
        WriteFinGate::Attempt
    }
}

pub fn classify_body_write_error(
    stream_blocked_or_done: bool,
    peer_stop_sending: bool,
    final_size: bool,
    invalid_stream_state: bool,
    frame_unexpected: bool,
) -> BodyWriteErrorAction {
    if stream_blocked_or_done {
        return BodyWriteErrorAction::RetryLater;
    }
    if peer_stop_sending || final_size || invalid_stream_state || frame_unexpected {
        return BodyWriteErrorAction::RetireNoFurtherFin { peer_stop_sending };
    }
    BodyWriteErrorAction::Fatal
}

pub fn refuse_closed_is_hard_error(fin_pending: bool, fin_done: bool, peer_stopped: bool) -> bool {
    matches!(
        gate_body_write(fin_pending, fin_done, peer_stopped),
        BodyWriteGate::RefuseClosed
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_refused_after_fin_pending_or_done_or_peer_stop() {
        assert_eq!(gate_body_write(false, false, false), BodyWriteGate::Allow);
        assert_eq!(
            gate_body_write(true, false, false),
            BodyWriteGate::RefuseClosed
        );
        assert_eq!(
            gate_body_write(false, true, false),
            BodyWriteGate::RefuseClosed
        );
        assert_eq!(
            gate_body_write(false, false, true),
            BodyWriteGate::RefuseClosed
        );
        assert!(refuse_closed_is_hard_error(true, false, false));
        assert!(refuse_closed_is_hard_error(false, true, false));
        assert!(refuse_closed_is_hard_error(false, false, true));
        assert!(!refuse_closed_is_hard_error(false, false, false));
    }

    #[test]
    fn write_fin_skipped_after_done_or_peer_stop() {
        assert_eq!(gate_write_fin(false, false), WriteFinGate::Attempt);
        assert_eq!(gate_write_fin(true, false), WriteFinGate::Skip);
        assert_eq!(gate_write_fin(false, true), WriteFinGate::Skip);
        assert_eq!(gate_write_fin(true, true), WriteFinGate::Skip);
    }

    #[test]
    fn body_errors_retire_without_further_fin() {
        assert_eq!(
            classify_body_write_error(true, false, false, false, false),
            BodyWriteErrorAction::RetryLater
        );
        assert_eq!(
            classify_body_write_error(false, true, false, false, false),
            BodyWriteErrorAction::RetireNoFurtherFin {
                peer_stop_sending: true
            }
        );
        assert_eq!(
            classify_body_write_error(false, false, true, false, false),
            BodyWriteErrorAction::RetireNoFurtherFin {
                peer_stop_sending: false
            }
        );
        assert_eq!(
            classify_body_write_error(false, false, false, true, false),
            BodyWriteErrorAction::RetireNoFurtherFin {
                peer_stop_sending: false
            }
        );
        assert_eq!(
            classify_body_write_error(false, false, false, false, true),
            BodyWriteErrorAction::RetireNoFurtherFin {
                peer_stop_sending: false
            }
        );
        assert_eq!(
            classify_body_write_error(false, false, false, false, false),
            BodyWriteErrorAction::Fatal
        );
    }

    #[test]
    fn peer_stop_blocks_body_and_fin() {
        assert_eq!(
            gate_body_write(false, false, true),
            BodyWriteGate::RefuseClosed
        );
        assert_eq!(gate_write_fin(false, true), WriteFinGate::Skip);
    }
}
