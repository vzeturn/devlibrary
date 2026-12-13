//! The HTTP hub adapter: signed requests with the adopted 1.x identity (PROTOCOL.md §1),
//! over the same client dl-agent 1.x uses (host failover, clock-skew retry).

use dl_agent::hub::HubClient;
use dl_agent_launcher::Error;
use dl_agent_launcher::manifest::Kind;
use dl_agent_launcher::update::Hub;

/// [`Hub`] over dl-agent's signed client.
pub struct HttpHub(pub HubClient);

fn hub_error(e: dl_agent::Error) -> Error {
    Error::Hub(e.to_string())
}

impl Hub for HttpHub {
    fn manifest(&self, kind: Kind, channel: &str) -> Result<Option<String>, Error> {
        // The payload line has no query: 1.x agents and hub rows use it unchanged.
        let query = (kind != Kind::Payload).then(|| kind.as_str());
        self.0
            .manifest_kind("dl-agent", channel, query)
            .map_err(hub_error)
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, Error> {
        self.0.download(url).map_err(hub_error)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use dl_agent::hub::Transport;
    use dl_agent::identity::{Identity, generate_key};

    use super::*;

    type Seen = Arc<Mutex<Vec<(String, bool)>>>;

    struct Fake {
        seen: Seen,
        status: u16,
    }

    impl Transport for Fake {
        fn send(
            &self,
            _method: &str,
            url: &str,
            headers: &[(&str, String)],
            _body: &[u8],
        ) -> Result<(u16, Vec<u8>), dl_agent::Error> {
            let signed = headers
                .iter()
                .any(|(k, _)| k.to_ascii_lowercase().contains("signature"));
            self.seen.lock().unwrap().push((url.to_string(), signed));
            Ok((self.status, b"body".to_vec()))
        }
    }

    fn hub(status: u16) -> (HttpHub, Seen) {
        let seen = Seen::default();
        let id = Identity::new(
            "a1",
            "t",
            "s",
            vec!["https://hub".into()],
            generate_key().unwrap(),
        );
        let t = Fake {
            seen: seen.clone(),
            status,
        };
        (HttpHub(HubClient::new(Box::new(t), id)), seen)
    }

    #[test]
    fn manifest_paths_per_kind_are_signed() {
        let (h, seen) = hub(200);
        for kind in [Kind::Payload, Kind::Content, Kind::Launcher] {
            assert_eq!(h.manifest(kind, "canary").unwrap().as_deref(), Some("body"));
        }
        let urls: Vec<(String, bool)> = seen.lock().unwrap().clone();
        let base = "https://hub/v1/releases/dl-agent/canary";
        assert_eq!(
            urls,
            [
                (base.to_string(), true),
                (format!("{base}?kind=content"), true),
                (format!("{base}?kind=launcher"), true),
            ]
        );
    }

    #[test]
    fn no_release_is_none_and_server_errors_are_hub_errors() {
        assert_eq!(hub(404).0.manifest(Kind::Content, "stable"), Ok(None));
        assert!(matches!(
            hub(500).0.manifest(Kind::Content, "stable"),
            Err(Error::Hub(_))
        ));
    }

    #[test]
    fn download_from_the_hub_is_signed() {
        let (h, seen) = hub(200);
        assert_eq!(h.download("https://hub/v1/a").unwrap(), b"body");
        assert!(seen.lock().unwrap()[0].1);
    }
}
