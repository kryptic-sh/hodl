//! Broadcasts in progress, and what the user is told of how they ended.
//!
//! Leaving the screen does not stop a broadcast, since the transaction may
//! already be with a server: the user is told how it ended instead.

use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{Receiver, TryRecvError};

use hodl_core::{Cancel, ChainId};

/// What to say of a broadcast that was not seen to succeed.
const UNSURE: &str = "may have been sent; check before sending again";

/// Typed result returned by the broadcast worker thread over its channel.
pub(crate) enum BroadcastOutcome {
    Ok(String),
    Err(String),
    TofuMismatch {
        host: String,
        pinned: String,
        presented: String,
    },
}

/// A broadcast whose outcome is still to come.
pub struct PendingBroadcast {
    pub(crate) chain: ChainId,
    pub(crate) rx: Receiver<BroadcastOutcome>,
    /// The attempt the worker is on.
    pub(crate) attempt: Arc<AtomicU32>,
    /// The broadcast's own flag: leaving the Send screen does not set it.
    pub(crate) cancel: Cancel,
}

impl PendingBroadcast {
    fn cancelled(&self) -> bool {
        self.cancel.check().is_err()
    }

    /// What to tell the user of how it ended. Anything but success leads with
    /// the warning: a server can take the transaction and lose its reply, and
    /// the next one then refuses it.
    pub(crate) fn report(&self, outcome: Option<&BroadcastOutcome>) -> String {
        match outcome {
            Some(BroadcastOutcome::Ok(txid)) => {
                format!("{} transaction sent: {txid}", self.chain.display_name())
            }
            _ if self.cancelled() => self.warning("The broadcast was stopped."),
            Some(BroadcastOutcome::Err(msg)) => self.warning(&format!("Broadcast failed: {msg}")),
            Some(BroadcastOutcome::TofuMismatch { host, .. }) => {
                self.warning(&format!("The certificate of {host} is not the pinned one."))
            }
            None => self.warning("The broadcast thread panicked."),
        }
    }

    fn warning(&self, why: &str) -> String {
        let chain = self.chain.display_name();
        format!("{chain} transaction {UNSURE}. {why}")
    }
}

/// The broadcasts the app follows, and how they ended.
#[derive(Default)]
pub struct LeftBroadcasts {
    pending: Vec<PendingBroadcast>,
    ended: Vec<String>,
}

impl LeftBroadcasts {
    pub fn follow(&mut self, broadcast: PendingBroadcast) {
        self.pending.push(broadcast);
    }

    /// Stop those in progress. A request already with a server still completes.
    pub fn cancel(&self) {
        for broadcast in &self.pending {
            broadcast.cancel.cancel();
        }
    }

    /// Take in those that have ended.
    pub fn poll(&mut self) {
        let ended = &mut self.ended;
        self.pending.retain(|broadcast| {
            let outcome = match broadcast.rx.try_recv() {
                Err(TryRecvError::Empty) => return true,
                outcome => outcome.ok(),
            };
            ended.push(broadcast.report(outcome.as_ref()));
            false
        });
    }

    /// Whether [`Self::notice`] has a spinner to animate.
    pub fn is_waiting(&self) -> bool {
        self.pending.iter().any(|b| !b.cancelled())
    }

    /// What to show the user, `None` if there is nothing to tell.
    pub fn notice(&self) -> Option<String> {
        let pending = self.pending.iter().map(|b| {
            if b.cancelled() {
                b.report(None)
            } else {
                let chain = b.chain.display_name();
                let frame = hjkl_editor_tui::spinner::frame();
                format!("{chain} broadcast in progress  {frame}")
            }
        });
        lines(pending.chain(self.ended.iter().cloned()))
    }

    /// Forget the outcomes that are part of `drawn`, the notice last on
    /// screen. One that came in since stays.
    pub fn dismiss(&mut self, drawn: &str) {
        self.ended
            .retain(|outcome| !drawn.contains(outcome.as_str()));
    }

    /// What to print once hodl has quit, which ends those still in progress.
    pub fn parting_words(&mut self) -> Option<String> {
        self.poll();
        let pending = self
            .pending
            .iter()
            .map(|b| b.warning("Its broadcast had not finished."));
        lines(self.ended.iter().cloned().chain(pending))
    }
}

fn lines(lines: impl Iterator<Item = String>) -> Option<String> {
    let lines: Vec<String> = lines.collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// A broadcast of which the test plays the worker.
#[cfg(test)]
pub(crate) fn pending(
    chain: ChainId,
) -> (std::sync::mpsc::Sender<BroadcastOutcome>, PendingBroadcast) {
    let (tx, rx) = std::sync::mpsc::channel();
    let broadcast = PendingBroadcast {
        chain,
        rx,
        attempt: Arc::default(),
        cancel: Cancel::default(),
    };
    (tx, broadcast)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Sender;

    use super::*;

    fn left() -> (Sender<BroadcastOutcome>, LeftBroadcasts) {
        let (tx, broadcast) = pending(ChainId::Bitcoin);
        let mut left = LeftBroadcasts::default();
        left.follow(broadcast);
        (tx, left)
    }

    #[test]
    fn a_stopped_broadcast_is_said_to_have_maybe_been_sent() {
        let (tx, mut left) = left();
        left.cancel();
        assert!(left.notice().unwrap().contains(UNSURE));
        assert!(!left.is_waiting());
        tx.send(BroadcastOutcome::Err("cancelled".into())).unwrap();
        left.poll();
        let notice = left.notice().unwrap();
        assert!(notice.contains(UNSURE), "{notice}");
        assert!(!notice.contains("failed"), "{notice}");
    }

    #[test]
    fn a_stopped_broadcast_that_got_through_is_reported_as_sent() {
        let (tx, mut left) = left();
        left.cancel();
        tx.send(BroadcastOutcome::Ok("abc".into())).unwrap();
        left.poll();
        assert!(left.notice().unwrap().ends_with("sent: abc"));
    }

    #[test]
    fn quitting_during_a_broadcast_is_reported() {
        let (_tx, mut left) = left();
        assert!(left.parting_words().unwrap().contains(UNSURE));
    }

    #[test]
    fn dismissing_forgets_only_the_outcomes_that_were_drawn() {
        let (tx, mut left) = left();
        let drawn = left.notice().unwrap();
        tx.send(BroadcastOutcome::Ok("abc".into())).unwrap();
        left.poll();
        left.dismiss(&drawn);
        let notice = left.notice().expect("not drawn yet");
        left.dismiss(&notice);
        assert_eq!(left.notice(), None);
    }
}
