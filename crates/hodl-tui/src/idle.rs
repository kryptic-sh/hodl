//! The idle deadline a screen locks or hides itself by.

use std::time::{
    Duration,
    Instant,
    SystemTime,
};

use crossterm::event::{
    Event,
    KeyEventKind,
};

/// When the last key came, and how long the next one may take.
///
/// The time since is read from both clocks and the longer counts: the monotonic
/// one stands still while some systems are suspended, and the wall clock can be
/// set back.
pub struct IdleTimer {
    timeout: Duration,
    since: Instant,
    since_wall: SystemTime,
}

impl IdleTimer {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            since: Instant::now(),
            since_wall: SystemTime::now(),
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Start the wait over.
    pub fn restart(&mut self) {
        self.since = Instant::now();
        self.since_wall = SystemTime::now();
    }

    fn idle(&self) -> Duration {
        let wall = self.since_wall.elapsed().unwrap_or_default();
        self.since.elapsed().max(wall)
    }

    pub fn remaining(&self) -> Duration {
        self.timeout.saturating_sub(self.idle())
    }

    pub fn expired(&self) -> bool {
        self.idle() >= self.timeout
    }

    /// Count `event` against the deadline. `false` for a key press or the mouse
    /// read after the deadline had passed: it is not to be acted on.
    pub fn admits(&mut self, event: &Event) -> bool {
        let input = match event {
            Event::Key(key) => key.kind == KeyEventKind::Press,
            Event::Mouse(_) => true,
            _ => false,
        };
        if !input {
            return true;
        }
        if self.expired() {
            return false;
        }
        self.restart();
        true
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;

    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(300);

    #[test]
    fn time_asleep_counts_against_the_deadline() {
        let mut timer = IdleTimer::new(TIMEOUT);
        // Only the wall clock went on.
        timer.since_wall -= TIMEOUT;
        assert!(timer.expired());
        assert_eq!(timer.remaining(), Duration::ZERO);
    }

    #[test]
    fn a_clock_set_back_does_not_put_the_deadline_off() {
        let mut timer = IdleTimer::new(Duration::from_millis(20));
        timer.since_wall += TIMEOUT;
        std::thread::sleep(Duration::from_millis(40));
        assert!(timer.expired());
    }

    #[test]
    fn only_a_key_read_in_time_puts_the_deadline_off() {
        let key = Event::Key(KeyCode::Char('y').into());
        let mut timer = IdleTimer::new(TIMEOUT);
        timer.since_wall -= TIMEOUT / 2;
        assert!(timer.admits(&key));
        assert!(timer.remaining() > TIMEOUT / 2);

        timer.since_wall -= TIMEOUT;
        assert!(!timer.admits(&key));
        assert!(timer.expired());
        assert!(timer.admits(&Event::Resize(80, 24)), "not a key");
    }
}
