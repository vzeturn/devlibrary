//! The launcher's [`Hub`] port over the 1.x agent's signed HTTP client, and the supervisor
//! hooks that poll it. Requests are signed with the adopted 1.x identity; releases are
//! verified with the release keys compiled into this binary.

use dl_agent::hub::HubClient;
use dl_agent_launcher::Error;
use dl_agent_launcher::maintenance::{Hooks, Poll};
use dl_agent_launcher::manifest::Kind;
use dl_agent_launcher::store::Store;
use dl_agent_launcher::update::Hub;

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
