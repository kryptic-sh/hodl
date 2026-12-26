//! Where the screens read the terminal: crossterm, and in tests a script, so
//! that a screen's own loop can be driven.

#[cfg(not(test))]
pub(crate) use crossterm::event::{
    poll,
    read,
};
#[cfg(test)]
pub(crate) use script::{
    poll,
    push,
    read,
};

#[cfg(test)]
mod script {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;
    use std::time::Duration;

    use crossterm::event::Event;

    thread_local! {
        /// The events still to come, each with how long it is yet to take.
        static SCRIPT: RefCell<VecDeque<(Duration, Event)>> =
            const { RefCell::new(VecDeque::new()) };
    }

    /// Have `event` arrive `after` the one before it has been read.
    pub(crate) fn push(after: Duration, event: Event) {
        SCRIPT.with_borrow_mut(|script| script.push_back((after, event)));
    }

    /// Wait for the next event. Once the script has ended, a wait is an error,
    /// which ends the loop under test.
    pub(crate) fn poll(wait: Duration) -> io::Result<bool> {
        SCRIPT.with_borrow_mut(|script| match script.front_mut() {
            Some((after, _)) if wait.is_zero() => Ok(after.is_zero()),
            Some((after, _)) => {
                std::thread::sleep(std::mem::take(after));
                Ok(true)
            }
            None if wait.is_zero() => Ok(false),
            None => Err(ended()),
        })
    }

    pub(crate) fn read() -> io::Result<Event> {
        let next = SCRIPT.with_borrow_mut(VecDeque::pop_front);
        next.map(|(_, event)| event).ok_or_else(ended)
    }

    fn ended() -> io::Error {
        io::Error::other("the script has ended")
    }
}
