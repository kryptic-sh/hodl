//! The confirm screen: what a built send is, the keys that answer it and how it
//! is drawn.

use std::sync::Arc;
use std::time::{
    Duration,
    Instant,
    SystemTime,
};

use crossterm::event::{
    KeyCode,
    KeyEvent,
    KeyModifiers,
};
use hodl_core::ChainId;
use hodl_wallet::mnemonic::Seed;
use ratatui::layout::Rect;
use ratatui::style::{
    Color,
    Style,
};
use ratatui::text::{
    Line,
    Span,
};
use ratatui::widgets::{
    Block,
    Borders,
    Clear,
    Paragraph,
    Wrap,
};

use super::{
    BroadcastPayload,
    Phase,
    SendState,
    start_broadcast,
};
use crate::active_chain::{
    PreparedSend,
    Summary,
    coin_amount,
};

/// How long a built send may wait for its yes before it is built again, with
/// the fee asked for anew.
pub(super) const QUOTE_MAX_AGE: Duration = Duration::from_secs(60);

/// How long no key may have been pressed, with the send on screen, for a `y` to
/// count. Longer than the usual wait before a held key repeats, so that a key
/// held down from before does not answer a screen nobody has read.
pub(super) const CONFIRM_QUIET: Duration = Duration::from_millis(750);

/// A built send that waits for the user's yes. It holds no secret.
pub(super) struct Quote {
    pub(super) send_params: hodl_core::SendParams,
    pub(super) prepared: PreparedSend,
    pub(super) summary: Summary,
    /// When the send was built, by the wall clock, which goes on while the
    /// computer sleeps.
    pub(super) built: SystemTime,
}

impl Quote {
    /// Whether it has waited too long and is to be built again. So it has when
    /// the clock has been set back, as the wait is then unknown.
    fn is_stale(&self) -> bool {
        !matches!(self.built.elapsed(), Ok(age) if age < QUOTE_MAX_AGE)
    }
}

impl SendState {
    /// A key that does not answer the confirm screen: the wait for a `y`
    /// starts over.
    pub(super) fn note_key(&mut self, now: Instant) {
        if let Phase::Confirm {
            quiet_since: Some(since),
            ..
        } = &mut self.phase
        {
            *since = now;
        }
    }

    /// Answer the confirm screen with a key pressed at `now`. A `y` signs and
    /// sends what was shown, or, if the send has waited too long, builds it again
    /// to be confirmed anew.
    pub(super) fn handle_confirm_key(&mut self, key: KeyEvent, seed: &[u8; 64], now: Instant) {
        let Phase::Confirm { quote, quiet_since } = &self.phase else {
            return;
        };
        let still =
            quiet_since.is_some_and(|since| now.saturating_duration_since(since) >= CONFIRM_QUIET);
        let chord = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let stale = quote.is_stale();
        self.note_key(now);
        match key.code {
            KeyCode::Char('y') if still && !chord => {}
            KeyCode::Esc | KeyCode::Char('n') => {
                self.phase = Phase::Form;
                return;
            }
            _ => return,
        }
        if stale {
            self.start_build(seed);
            self.requoted = true;
            return;
        }
        match std::mem::replace(&mut self.phase, Phase::Form) {
            Phase::Confirm { quote, .. } => self.send(*quote, seed),
            other => self.phase = other,
        }
    }

    /// Start signing and broadcasting a confirmed send.
    fn send(&mut self, quote: Quote, seed: &[u8; 64]) {
        self.phase = Phase::Broadcasting(start_broadcast(BroadcastPayload {
            chain: self.chain,
            config: self.config.clone(),
            seed: Seed::copy_of(seed),
            account: self.account,
            send_params: quote.send_params,
            prepared: quote.prepared,
            known_hosts: Arc::clone(&self.known_hosts),
            data_root: self.data_root.clone(),
        }));
    }
}

/// Draw what is about to be signed. Returns whether all of it fitted: a send is
/// not confirmed on a screen that cuts it off.
pub(super) fn draw_confirm(
    f: &mut ratatui::Frame,
    area: Rect,
    chain: ChainId,
    quote: &Quote,
    requoted: bool,
) -> bool {
    const LABEL_WIDTH: usize = 11;
    let block = Block::default()
        .title(format!(" hodl • Send {} — confirm ", chain.display_name()))
        .borders(Borders::ALL)
        .style(Style::default().fg(Color::Yellow));
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);

    let summary = &quote.summary;
    let fee = coin_amount(summary.fee, chain);
    let fee = if summary.fee_is_ceiling {
        format!("at most {fee}")
    } else {
        fee
    };
    let total = summary.amount.saturating_add(summary.fee);
    let mut rows = vec![
        ("To", quote.send_params.to.as_str().to_string()),
        ("Amount", coin_amount(summary.amount, chain)),
        ("Fee", fee),
        ("Fee rate", summary.rate.clone()),
        ("Total", coin_amount(total, chain)),
        ("Left after", coin_amount(summary.left, chain)),
    ];
    rows.extend(summary.notes.iter().cloned());

    // Wrapped here, so that the count of lines is the one drawn.
    let width = usize::from(inner.width).saturating_sub(LABEL_WIDTH);
    let mut lines = Vec::new();
    for (label, text) in rows {
        let chars: Vec<char> = text.chars().collect();
        for (i, piece) in chars.chunks(width.max(1)).enumerate() {
            let label = if i == 0 { label } else { "" };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{label:<LABEL_WIDTH$}"),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    piece.iter().collect::<String>(),
                    Style::default().fg(Color::White),
                ),
            ]));
        }
    }
    lines.push(Line::from(""));
    if requoted {
        lines.push(Line::from("Fee asked for again: check it."));
    }
    lines.push(Line::from(
        "y send, after a moment without keys  •  Esc back",
    ));

    let fits = width > 0 && lines.len() <= usize::from(inner.height);
    if fits {
        f.render_widget(Paragraph::new(lines), inner);
    } else {
        let text = "Window too small to show the send: enlarge it, or Esc.";
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }), inner);
    }
    fits
}
