//! The accepted connection: plain TCP (tests) or TLS, plus bytes already read.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::Duration;

use dl_tls::TlsStream;

enum Conn {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

/// An accepted client connection. It implements [`Read`] and [`Write`] (decrypting and
/// encrypting when TLS is on) and is what an upgraded WebSocket runs over.
pub struct EdgeStream {
    conn: Conn,
    peer: SocketAddr,
    /// Bytes the HTTP layer read past the end of a request; served before the socket.
    pending: Vec<u8>,
    pending_pos: usize,
}

impl EdgeStream {
    pub(crate) fn plain(tcp: TcpStream, peer: SocketAddr) -> EdgeStream {
        EdgeStream::new(Conn::Plain(tcp), peer)
    }

    pub(crate) fn tls(tls: TlsStream<TcpStream>, peer: SocketAddr) -> EdgeStream {
        EdgeStream::new(Conn::Tls(Box::new(tls)), peer)
    }

    fn new(conn: Conn, peer: SocketAddr) -> EdgeStream {
        EdgeStream {
            conn,
            peer,
            pending: Vec::new(),
            pending_pos: 0,
        }
    }

    /// Queues bytes to be read before anything else from the socket.
    pub(crate) fn push_back(&mut self, bytes: Vec<u8>) {
        self.pending = bytes;
        self.pending_pos = 0;
    }

    /// The client's address.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    /// Whether the connection is TLS.
    pub fn is_tls(&self) -> bool {
        matches!(self.conn, Conn::Tls(_))
    }

    /// The SNI the client sent (TLS only).
    pub fn server_name(&self) -> Option<&str> {
        match &self.conn {
            Conn::Tls(t) => t.server_name(),
            Conn::Plain(_) => None,
        }
    }

    fn tcp(&self) -> &TcpStream {
        match &self.conn {
            Conn::Plain(t) => t,
            Conn::Tls(t) => t.get_ref(),
        }
    }

    /// Sets the read timeout of the socket (`None` blocks forever). A timed-out read fails
    /// with `WouldBlock` or `TimedOut` and loses no data.
    ///
    /// # Errors
    /// The OS error, including `InvalidInput` for a zero duration.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.tcp().set_read_timeout(timeout)
    }

    /// Sets the write timeout of the socket.
    ///
    /// # Errors
    /// The OS error, including `InvalidInput` for a zero duration.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.tcp().set_write_timeout(timeout)
    }

    /// Ends the connection: sends TLS close_notify when TLS is on, then closes both
    /// directions of the socket.
    ///
    /// # Errors
    /// The error of the close_notify write or of the socket shutdown.
    pub fn shutdown(&mut self) -> io::Result<()> {
        if let Conn::Tls(t) = &mut self.conn {
            t.shutdown()?;
        }
        match self.tcp().shutdown(Shutdown::Both) {
            // The peer may already have closed: nothing is left to end.
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Ok(()),
            other => other,
        }
    }
}

impl Read for EdgeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending_pos < self.pending.len() {
            let rest = &self.pending[self.pending_pos..];
            let n = rest.len().min(buf.len());
            buf[..n].copy_from_slice(&rest[..n]);
            self.pending_pos += n;
            return Ok(n);
        }
        match &mut self.conn {
            Conn::Plain(t) => t.read(buf),
            Conn::Tls(t) => t.read(buf),
        }
    }
}

impl Write for EdgeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.conn {
            Conn::Plain(t) => t.write(buf),
            Conn::Tls(t) => t.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.conn {
            Conn::Plain(t) => t.flush(),
            Conn::Tls(t) => t.flush(),
        }
    }
}

impl fmt::Debug for EdgeStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EdgeStream")
            .field("peer", &self.peer)
            .field("tls", &self.is_tls())
            .finish_non_exhaustive()
    }
}
