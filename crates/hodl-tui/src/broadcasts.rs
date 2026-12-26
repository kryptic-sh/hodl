//! Broadcasts in progress, and what the user is told of how they ended.
//!
//! Leaving the screen does not stop a broadcast, since the transaction may
//! already be with a server: the user is told how it ended instead.

use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{
    Receiver,
    TryRecvError,
};
use std::sync::{
    Arc,
    OnceLock,
};

use hodl_core::error::escape_unseen;
use hodl_core::{
    Cancel,
    ChainId,
    TxId,
};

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
    /// The transaction's id, set by the worker once it is signed. Nothing is
    /// sent before then.
    pub(crate) signed: Arc<OnceLock<TxId>>,
}

impl PendingBroadcast {
    fn cancelled(&self) -> bool {
        self.cancel.check().is_err()
    }

    /// Whether it got as far as a transaction that a server could be given.
    pub(crate) fn may_have_been_sent(&self) -> bool {
        self.signed.get().is_some()
    }

    /// What to tell the user of how it ended. Anything but success of a signed
    /// transaction leads with the warning: a server can take it and lose its
    /// reply, and the next one then refuses it.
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
        match self.signed.get() {
            Some(id) => format!("{chain} transaction {id} {UNSURE}. {why}"),
            None => format!("{chain} transaction was not sent. {why}"),
        }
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

    /// Take in the outcome of one that ended on a screen that is now gone.
    pub fn tell(&mut self, report: String) {
        self.ended.push(report);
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
    /// Printed past ratatui, which drops control characters elsewhere, so they
    /// are taken out here, and what else cannot be seen is escaped: a server's
    /// text is part of it.
    pub fn parting_words(&mut self) -> Option<String> {
        self.poll();
        // So that one not yet signed stays unsent once it is said to be.
        self.cancel();
        let pending = self
            .pending
            .iter()
            .map(|b| b.warning("Its broadcast had not finished."));
        lines(self.ended.iter().cloned().chain(pending).map(|line| {
            let line: String = line.chars().filter(|c| !c.is_control()).collect();
            escape_unseen(&line)
        }))
    }
}

fn lines(lines: impl Iterator<Item = String>) -> Option<String> {
    let lines: Vec<String> = lines.collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// A broadcast of which the test plays the worker, its transaction signed.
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
        signed: Arc::new(OnceLock::from(TxId("f00d".into()))),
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
    fn what_is_printed_on_quitting_has_no_control_characters() {
        let (tx, mut left) = left();
        let said = "refused\u{1b}]52;c;eA==\u{7}\r\n\u{9b}2J";
        tx.send(BroadcastOutcome::Err(said.into())).unwrap();
        let words = left.parting_words().unwrap();
        assert!(!words.chars().any(char::is_control), "{words:?}");
        assert!(words.ends_with("refused]52;c;eA==2J"), "{words}");
    }

    #[test]
    fn what_is_printed_on_quitting_has_no_invisible_characters() {
        let (tx, mut left) = left();
        let said = "refused \u{202e}ton\u{200b}";
        tx.send(BroadcastOutcome::Err(said.into())).unwrap();
        let words = left.parting_words().unwrap();
        assert!(words.ends_with("refused \\u{202e}ton\\u{200b}"), "{words}");
    }

    #[test]
    fn a_broadcast_that_was_not_signed_is_said_not_to_have_been_sent() {
        let (tx, mut broadcast) = pending(ChainId::Bitcoin);
        broadcast.signed = Arc::default();
        let cancel = broadcast.cancel.clone();
        let mut left = LeftBroadcasts::default();
        left.follow(broadcast);

        let words = left.parting_words().unwrap();
        assert!(words.contains("was not sent"), "{words}");
        assert!(!words.contains(UNSURE), "{words}");
        assert!(cancel.check().is_err(), "it could still be sent");

        tx.send(BroadcastOutcome::Err("no server".into())).unwrap();
        left.poll();
        let notice = left.notice().unwrap();
        assert!(notice.contains("was not sent"), "{notice}");
        assert!(!notice.contains(UNSURE), "{notice}");
    }

    #[test]
    fn quitting_during_a_broadcast_is_reported() {
        let (_tx, mut left) = left();
        let words = left.parting_words().unwrap();
        assert!(words.contains(UNSURE), "{words}");
        assert!(words.contains("f00d"), "{words}");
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
