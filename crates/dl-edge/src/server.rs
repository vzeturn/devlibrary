//! The listener, the thread-per-connection accept loop and the shutdown handle.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::canonical_ip;
use crate::handler::NotFound;
use crate::limiter::Limiter;
use crate::{Authenticator, DenyAll, EdgeConfig, Error, Event, Handler, WsHandler, conn};

type Observer = Box<dyn Fn(&Event) + Send + Sync>;

/// State shared by every connection thread.
pub(crate) struct Shared {
    pub config: EdgeConfig,
    pub handler: Box<dyn Handler>,
    pub auth: Box<dyn Authenticator>,
    pub ws: Option<Box<dyn WsHandler>>,
    observer: Option<Observer>,
    pub ip_limiter: Limiter<IpAddr>,
    pub token_limiter: Limiter<[u8; 32]>,
    pub stop: Arc<AtomicBool>,
    /// Open connections: the total and per source IP, changed together under one lock.
    slots: Mutex<Slots>,
}

#[derive(Default)]
struct Slots {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
}

impl Shared {
    pub(crate) fn emit(&self, event: Event) {
        if let Some(observer) = &self.observer {
            observer(&event);
        }
    }
}

/// Counts one open connection (in the total and for its source IP); the slot is released when
/// the connection thread ends, however it ends (also when the thread cannot be started or the
/// handler panics).
struct Slot {
    shared: Arc<Shared>,
    ip: IpAddr,
}

impl Slot {
    /// Takes a slot for a connection from `ip`, or `None` when `max_connections` or
    /// `max_connections_per_ip` are already in use.
    fn acquire(shared: &Arc<Shared>, ip: IpAddr) -> Option<Slot> {
        let ip = canonical_ip(ip);
        let mut slots = shared.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if slots.total >= shared.config.max_connections {
            return None;
        }
        let held = slots.per_ip.entry(ip).or_insert(0);
        if *held >= shared.config.max_connections_per_ip {
            return None;
        }
        *held += 1;
        slots.total += 1;
        Some(Slot {
            shared: Arc::clone(shared),
            ip,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut slots = self
            .shared
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        slots.total = slots.total.saturating_sub(1);
        if let Some(held) = slots.per_ip.get_mut(&self.ip) {
            *held = held.saturating_sub(1);
            if *held == 0 {
                slots.per_ip.remove(&self.ip);
            }
        }
    }
}

/// The LAN edge server: binds, accepts, and serves each connection on its own thread.
///
/// Configure it with the builder methods, then call [`run`](EdgeServer::run) (blocks) or
/// [`spawn`](EdgeServer::spawn).
pub struct EdgeServer {
    listener: TcpListener,
    addr: SocketAddr,
    config: EdgeConfig,
    handler: Box<dyn Handler>,
    auth: Box<dyn Authenticator>,
    ws: Option<Box<dyn WsHandler>>,
    observer: Option<Observer>,
    stop: Arc<AtomicBool>,
}

impl EdgeServer {
    /// Validates `config` and binds its address. Nothing is accepted before
    /// [`run`](Self::run) or [`spawn`](Self::spawn).
    ///
    /// # Errors
    /// [`Error::Config`] for an invalid configuration (see [`EdgeConfig::validate`]) and
    /// [`Error::Io`] when the address cannot be bound.
    pub fn bind(config: EdgeConfig) -> Result<EdgeServer, Error> {
        config.validate()?;
        let listener = TcpListener::bind(config.bind)?;
        let addr = listener.local_addr()?;
        Ok(EdgeServer {
            listener,
            addr,
            config,
            handler: Box::new(NotFound),
            auth: Box::new(DenyAll),
            ws: None,
            observer: None,
            stop: Arc::new(AtomicBool::new(false)),
        })
    }

    /// The bound address (with the real port when the configuration asked for port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Sets the handler for requests that are not built-in routes (default: 404).
    #[must_use]
    pub fn handler(mut self, handler: impl Handler) -> EdgeServer {
        self.handler = Box::new(handler);
        self
    }

    /// Sets the authenticator for WebSocket upgrades (default: [`DenyAll`], 401).
    #[must_use]
    pub fn authenticator(mut self, auth: impl Authenticator) -> EdgeServer {
        self.auth = Box::new(auth);
        self
    }

    /// Sets the WebSocket session handler. Without one `/edge/v1/ws` answers 404.
    #[must_use]
    pub fn ws_handler(mut self, ws: impl WsHandler) -> EdgeServer {
        self.ws = Some(Box::new(ws));
        self
    }

    /// Sets a callback for [`Event`]s (logging, counters). It runs on connection threads and
    /// must not block.
    #[must_use]
    pub fn observer(mut self, observer: impl Fn(&Event) + Send + Sync + 'static) -> EdgeServer {
        self.observer = Some(Box::new(observer));
        self
    }

    /// A handle that stops [`run`](Self::run) from another thread.
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        ShutdownHandle {
            stop: Arc::clone(&self.stop),
            wake: wake_addr(self.addr),
        }
    }

    /// Accepts connections until a [`ShutdownHandle`] stops it. This call does not wait for
    /// open connections: one that is serving a request finishes it and closes, but an idle
    /// keep-alive connection, a connection waiting for its next request head and an upgraded
    /// WebSocket session outlive shutdown until their own timeout ends them
    /// (`idle_timeout`, or the WebSocket handler returning), so a process that must not leave
    /// them behind has to exit after this returns.
    ///
    /// # Errors
    /// [`Error::Io`] when accepting keeps failing (for example out of file descriptors).
    pub fn run(self) -> Result<(), Error> {
        let EdgeServer {
            listener,
            config,
            handler,
            auth,
            ws,
            observer,
            stop,
            ..
        } = self;
        let shared = Arc::new(Shared {
            ip_limiter: Limiter::new(config.ip_limit, config.max_rate_keys),
            token_limiter: Limiter::new(config.token_limit, config.max_rate_keys),
            config,
            handler,
            auth,
            ws,
            observer,
            stop,
            slots: Mutex::new(Slots::default()),
        });
        let mut failures = 0u32;
        loop {
            let (tcp, peer) = match listener.accept() {
                Ok(accepted) => {
                    failures = 0;
                    accepted
                }
                Err(e) => {
                    if shared.stop.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::TimedOut
                    ) {
                        continue;
                    }
                    // Typically EMFILE: back off, and give up when it does not clear.
                    failures += 1;
                    if failures > 100 {
                        return Err(Error::Io(e));
                    }
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
            };
            if shared.stop.load(Ordering::Acquire) {
                return Ok(()); // the wake-up connection of ShutdownHandle
            }
            let Some(slot) = Slot::acquire(&shared, peer.ip()) else {
                shared.emit(Event::Refused { peer });
                continue; // `tcp` drops: the client sees a closed connection
            };
            let conn_shared = Arc::clone(&shared);
            let spawned = thread::Builder::new()
                .name("dl-edge-conn".to_owned())
                .stack_size(1 << 20)
                .spawn(move || {
                    let _slot = slot;
                    conn::serve(&conn_shared, tcp, peer);
                });
            if let Err(e) = spawned {
                shared.emit(Event::ConnectionError {
                    peer,
                    error: format!("cannot start connection thread: {e}"),
                });
            }
        }
    }

    /// Runs the accept loop on a new thread.
    ///
    /// # Errors
    /// [`Error::Io`] when the thread cannot be started.
    pub fn spawn(self) -> Result<RunningServer, Error> {
        let addr = self.addr;
        let shutdown = self.shutdown_handle();
        let thread = thread::Builder::new()
            .name("dl-edge-accept".to_owned())
            .spawn(move || self.run())?;
        Ok(RunningServer {
            addr,
            shutdown,
            thread,
        })
    }
}

impl std::fmt::Debug for EdgeServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeServer")
            .field("addr", &self.addr)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Stops an [`EdgeServer`] from any thread.
#[derive(Debug, Clone)]
pub struct ShutdownHandle {
    stop: Arc<AtomicBool>,
    wake: SocketAddr,
}

impl ShutdownHandle {
    /// Asks the accept loop to end. It wakes the blocked `accept` with one connection to the
    /// server's own address, which the loop discards.
    ///
    /// # Errors
    /// [`Error::Io`] when the wake-up connection fails; the loop then ends at the next
    /// connection anyone makes.
    pub fn shutdown(&self) -> Result<(), Error> {
        self.stop.store(true, Ordering::Release);
        std::net::TcpStream::connect_timeout(&self.wake, Duration::from_secs(2))?;
        Ok(())
    }
}

/// An accept loop running on its own thread; see [`EdgeServer::spawn`].
#[derive(Debug)]
pub struct RunningServer {
    addr: SocketAddr,
    shutdown: ShutdownHandle,
    thread: JoinHandle<Result<(), Error>>,
}

impl RunningServer {
    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// A handle that can stop this server.
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.shutdown.clone()
    }

    /// Stops the accept loop and waits for it.
    ///
    /// When the wake-up connection fails the loop is still blocked in `accept` and joining
    /// would hang, so this returns that error at once without waiting: the stop flag is set,
    /// the loop thread is left running and ends at the next connection anyone makes.
    ///
    /// # Errors
    /// [`Error::Io`] when the wake-up connection failed (nothing was joined) or the loop thread
    /// panicked; otherwise the error that ended the loop.
    pub fn stop(self) -> Result<(), Error> {
        self.shutdown.shutdown()?;
        self.thread
            .join()
            .map_err(|_| Error::Io(io::Error::other("accept thread panicked")))?
    }
}

/// The address to connect to for waking `accept`: a wildcard bind is reached via loopback.
fn wake_addr(addr: SocketAddr) -> SocketAddr {
    let ip = match addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    SocketAddr::new(ip, addr.port())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// A closed port of the loopback interface: connecting to it fails at once.
    fn dead_addr() -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        addr
    }

    #[test]
    fn stop_does_not_join_when_the_wake_up_connect_fails() {
        let (release, parked) = mpsc::channel::<()>();
        let thread = thread::spawn(move || {
            // Stands for an accept loop still blocked in accept().
            parked.recv().ok();
            Ok(())
        });
        let server = RunningServer {
            addr: dead_addr(),
            shutdown: ShutdownHandle {
                stop: Arc::new(AtomicBool::new(false)),
                wake: dead_addr(),
            },
            thread,
        };
        let (done, result) = mpsc::channel();
        thread::spawn(move || done.send(server.stop()).ok());
        let outcome = result
            .recv_timeout(Duration::from_secs(5))
            .expect("stop() must return, not join a loop that was never woken");
        assert!(matches!(outcome, Err(Error::Io(_))), "{outcome:?}");
        release.send(()).ok();
    }
}
