//! The client's sockets: how they are dialled, and how long each is waited on.

use std::io::{
    self,
    ErrorKind,
    Read,
    Write,
};
use std::net::TcpStream;
use std::sync::{
    Arc,
    Mutex,
    mpsc,
};
use std::time::{
    Duration,
    Instant,
};

use hodl_core::error::{
    Error,
    Result,
};
use hodl_core::proxy::parse_socks5_url;

/// How long a server may stay silent, in a handshake or over a reply. Tests
/// that wait it out have no reason to wait as long.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });

/// The longest a connect, a handshake or a reply may take as a whole, however
/// steadily the server or the proxy sends. Long enough for Tor.
pub const DEADLINE: Duration = Duration::from_secs(if cfg!(test) { 4 } else { 60 });

/// Whether a time limit ended the read or write that gave `e`. Which of the two
/// kinds says so depends on the OS.
pub fn timed_out(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// Said of a server that stayed silent for [`REPLY_TIMEOUT`].
pub fn no_reply() -> String {
    format!("no reply within {} s", REPLY_TIMEOUT.as_secs())
}

/// The error for what [`DEADLINE`] ended, `what` saying what there was not.
fn overdue(what: &str) -> io::Error {
    let why = format!("{what} within {} s", DEADLINE.as_secs());
    io::Error::new(ErrorKind::TimedOut, why)
}

/// What there was not when [`DEADLINE`] ended a read or a write.
const NO_WHOLE_REPLY: &str = "no complete reply";

/// When what a socket is waited on for is overdue, shared with whoever says
/// what that is.
#[derive(Clone)]
pub struct Due(Arc<Mutex<Instant>>);

impl Due {
    /// [`DEADLINE`] from now.
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Instant::now() + DEADLINE)))
    }

    /// Wait for something new.
    pub fn restart(&self) {
        *self.0.lock().unwrap() = Instant::now() + DEADLINE;
    }

    pub fn left(&self) -> Duration {
        self.0
            .lock()
            .unwrap()
            .saturating_duration_since(Instant::now())
    }
}

/// A socket whose reads and writes give up after [`REPLY_TIMEOUT`] of silence,
/// and all of them once `due` has passed.
pub struct Timed {
    tcp: TcpStream,
    due: Due,
}

impl Timed {
    /// `tcp` with its deadline running, and the deadline.
    pub fn new(tcp: TcpStream) -> (Self, Due) {
        let due = Due::new();
        let timed = Self {
            tcp,
            due: due.clone(),
        };
        (timed, due)
    }

    /// The time the next read or write may take.
    fn budget(&self) -> io::Result<Duration> {
        let left = self.due.left();
        if left.is_zero() {
            return Err(overdue(NO_WHOLE_REPLY));
        }
        Ok(left.min(REPLY_TIMEOUT))
    }
}

/// `result` of a read or write given `budget`: a timeout that came of the
/// deadline, not of the server's silence, says so.
fn cut_short(result: io::Result<usize>, budget: Duration) -> io::Result<usize> {
    result.map_err(|e| {
        if budget < REPLY_TIMEOUT && timed_out(&e) {
            overdue(NO_WHOLE_REPLY)
        } else {
            e
        }
    })
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let budget = self.budget()?;
        self.tcp.set_read_timeout(Some(budget))?;
        cut_short(self.tcp.read(buf), budget)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let budget = self.budget()?;
        self.tcp.set_write_timeout(Some(budget))?;
        cut_short(self.tcp.write(buf), budget)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

/// Run `connect` on a thread of its own and give up on it after [`DEADLINE`]:
/// neither a name lookup nor the SOCKS5 crate takes a time limit. A thread given
/// up on ends when the system or the proxy lets it, and what it connects by then
/// is closed.
fn in_time(
    connect: impl FnOnce() -> io::Result<TcpStream> + Send + 'static,
) -> io::Result<TcpStream> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // With the wait over there is no receiver: the stream is dropped.
        let _ = tx.send(connect());
    });
    rx.recv_timeout(DEADLINE)
        .unwrap_or_else(|_| Err(overdue("no connection")))
}

/// Open a TCP connection to `host:port`.
pub fn dial(host: &str, port: u16) -> Result<TcpStream> {
    let to = (host.to_owned(), port);
    in_time(move || TcpStream::connect(to))
        .map_err(|e| Error::Network(format!("TCP connect {host}:{port}: {e}")))
}

/// Open a connection to `host:port` through the SOCKS5 proxy at `proxy_url`,
/// which resolves the name.
pub fn dial_via_socks5(host: &str, port: u16, proxy_url: &str) -> Result<TcpStream> {
    let proxy = parse_socks5_url(proxy_url)?;
    let target = host.to_owned();
    in_time(move || {
        let proxy = (proxy.0.as_str(), proxy.1);
        let stream = socks::Socks5Stream::connect(proxy, (target.as_str(), port))?;
        Ok(stream.into_inner())
    })
    .map_err(|e| Error::Network(format!("SOCKS5 connect {host}:{port}: {e}")))
}
