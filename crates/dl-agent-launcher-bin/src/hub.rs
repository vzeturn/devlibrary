//! The launcher's [`Hub`] port over the 1.x agent's signed HTTP client, and the supervisor
//! hooks that poll it. Requests are signed with the adopted 1.x identity; releases are
//! verified with the release keys compiled into this binary.

use dl_agent::hub::HubClient;
use dl_agent_launcher::Error;
use dl_agent_launcher::maintenance::{Hooks, Poll};
use dl_agent_launcher::manifest::{Kind, TrustedKeys};
use dl_agent_launcher::store::Store;
use dl_agent_launcher::update::{Health, Hub, Outcome, Updater};

/// Hub product of every launcher line; the hub stores the other kinds as `dl-agent-<kind>`.
pub use dl_agent_launcher::PRODUCT;

/// [`Hub`] over [`HubClient`].
pub struct HubAdapter {
    /// Signed client.
    pub client: HubClient,
}

impl Hub for HubAdapter {
    fn manifest(&self, kind: Kind, channel: &str) -> Result<Option<String>, Error> {
        let query = (kind != Kind::Payload).then(|| kind.as_str());
        self.client
            .manifest_of_kind(PRODUCT, channel, query)
            .map_err(|e| Error::Hub(e.to_string()))
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.client
            .download(url)
            .map_err(|e| Error::Hub(e.to_string()))
    }

    fn target(&self) -> String {
        dl_agent::current_target()
    }
}

/// Content packs have no process to judge: the signed manifest, the verified hash and the
/// atomic pointer flip are the whole check, and the payload keeps running.
struct NoProcess;
impl Health for NoProcess {
    fn healthy(&self, _version: &str) -> bool {
        true
    }
}

/// Polls signed kind=content packs into their own store after the wrapped hooks have had
/// their turn. A pack never restarts the payload, so a swap is logged and the poll is idle.
pub struct ContentPoller<'a, H: Hub, C: Store, K> {
    /// Hooks run first (payload and launcher updates, swap confirmation).
    pub inner: K,
    /// Hub port.
    pub hub: &'a H,
    /// Content store (`content/` with `content-current`/`content-previous`).
    pub content: C,
    /// Trusted release keys.
    pub trusted: &'a TrustedKeys,
    /// Product name manifests must carry.
    pub product: &'a str,
    /// Channel.
    pub channel: &'a str,
    /// Poll period.
    pub interval_ms: u64,
    /// Replay guard for content manifests.
    pub last_published: u64,
    /// Next poll time.
    pub next_at: u64,
}

impl<S: Store, H: Hub, C: Store, K: Hooks<S>> Hooks<S> for ContentPoller<'_, H, C, K> {
    fn confirmed(&mut self, version: &str) -> Result<(), Error> {
        self.inner.confirmed(version)
    }

    fn poll(&mut self, store: &mut S, now_ms: u64) -> Result<Poll, Error> {
        let out = self.inner.poll(store, now_ms)?;
        if out != Poll::Idle || now_ms < self.next_at {
            return Ok(out);
        }
        // Scheduled first so a failing hub is retried next interval, not every probe.
        self.next_at = now_ms.saturating_add(self.interval_ms);
        let mut up = Updater {
            hub: self.hub,
            store: &mut self.content,
            health: &NoProcess,
            trusted: self.trusted,
            product: self.product,
            kind: Kind::Content,
            channel: self.channel,
            last_published: self.last_published,
        };
        let res = up.check();
        self.last_published = up.last_published;
        if let Outcome::Applied(v) = res? {
            dl_agent_launcher::servicelog::line(&format!("update: content pack {v} is current"));
        }
        Ok(Poll::Idle)
    }
}

/// Writes what a poll did to the service log; the decisions stay with the wrapped hooks.
pub struct Logged<H>(pub H);

impl<S: Store, H: Hooks<S>> Hooks<S> for Logged<H> {
    fn confirmed(&mut self, version: &str) -> Result<(), Error> {
        self.0.confirmed(version)
    }

    fn poll(&mut self, store: &mut S, now_ms: u64) -> Result<Poll, Error> {
        let out = self.0.poll(store, now_ms);
        match &out {
            Ok(Poll::Idle) => {}
            Ok(p) => dl_agent_launcher::servicelog::line(&format!("update: {p:?}")),
            Err(e) => dl_agent_launcher::servicelog::line(&format!("update failed: {e}")),
        }
        out
    }
}

#[cfg(test)]
#[path = "hub_tests.rs"]
mod tests;
