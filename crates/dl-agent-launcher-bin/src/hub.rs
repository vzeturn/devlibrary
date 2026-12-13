//! HTTP hub adapter: the launcher's `Hub` port over the 1.x signed hub client (same request
//! signing, host failover and artifact download rules), so no second HTTP stack exists.

use std::path::Path;

use dl_agent::hub::{HttpTransport, HubClient};
use dl_agent::identity::Identity;
use dl_agent_launcher::Error;
use dl_agent_launcher::config::{HUB_PRODUCT, kind_query};
use dl_agent_launcher::manifest::Kind;
use dl_agent_launcher::update::Hub;

/// Signed hub client for the adopted 1.x identity.
pub struct HttpHub {
    client: HubClient,
}

impl HttpHub {
    /// Loads the 1.x identity from the data dir (read-only) and opens the client.
    pub fn open(data_dir: &Path) -> Result<HttpHub, Error> {
        let id = Identity::load(data_dir).map_err(|e| Error::Identity(e.to_string()))?;
        Ok(HttpHub {
            client: HubClient::new(Box::new(HttpTransport::new()), id),
        })
    }
}

impl Hub for HttpHub {
    fn manifest(&self, kind: Kind, channel: &str) -> Result<Option<String>, Error> {
        self.client
            .manifest_kind(HUB_PRODUCT, channel, kind_query(kind))
            .map_err(|e| Error::Hub(e.to_string()))
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.client
            .download(url)
            .map_err(|e| Error::Hub(e.to_string()))
    }
}
