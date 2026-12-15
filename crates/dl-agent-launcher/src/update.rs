//! The update flow: manifest -> verify -> download -> verify bytes -> stage -> flip ->
//! health check -> commit, or roll back. Ports only; no service-manager access exists here.

use crate::Error;
use crate::manifest::{Kind, PackageManifest, TrustedKeys, parse_version};
use crate::store::Store;

/// Versions kept after a successful update: current and previous.
pub const KEEP_VERSIONS: usize = 2;

/// Hub port.
pub trait Hub {
    /// Latest signed manifest text for a kind and channel, or `None`.
    fn manifest(&self, kind: Kind, channel: &str) -> Result<Option<String>, Error>;
    /// Downloads a package.
    fn download(&self, url: &str) -> Result<Vec<u8>, Error>;
    /// Build target whose artifact this machine takes; `any` for platform-free packages.
    fn target(&self) -> String {
        "any".to_string()
    }
}

/// Health port: starts the staged payload (already current) and says if it is good.
pub trait Health {
    /// `true` when the payload registered and stayed up.
    fn healthy(&self, version: &str) -> bool;
}

/// What an update check did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing newer.
    UpToDate,
    /// New version is current and healthy.
    Applied(String),
}

/// Drives updates of one kind on one channel.
pub struct Updater<'a, H: Hub, S: Store, C: Health> {
    /// Hub port.
    pub hub: &'a H,
    /// Payload store.
    pub store: &'a mut S,
    /// Health check.
    pub health: &'a C,
    /// Trusted release keys.
    pub trusted: &'a TrustedKeys,
    /// Product name that manifests must carry.
    pub product: &'a str,
    /// Package kind this updater handles.
    pub kind: Kind,
    /// Channel.
    pub channel: &'a str,
    /// Highest `published_at` accepted so far (replay guard); updated on apply.
    pub last_published: u64,
}

impl<H: Hub, S: Store, C: Health> Updater<'_, H, S, C> {
    /// One update check. Any error leaves the current version running.
    pub fn check(&mut self) -> Result<Outcome, Error> {
        let Some(text) = self.hub.manifest(self.kind, self.channel)? else {
            return Ok(Outcome::UpToDate);
        };
        let m = PackageManifest::open(&text, &self.hub.target(), self.trusted)?.manifest;
        if m.product != self.product || m.kind != self.kind || m.channel != self.channel {
            return Err(Error::Manifest(
                "manifest is for another product, kind or channel".into(),
            ));
        }
        if m.published_at < self.last_published {
            return Err(Error::Stale("manifest older than the last accepted".into()));
        }
        if let Some(cur) = self.store.current()
            && parse_version(&m.version)? <= parse_version(&cur)?
        {
            return Ok(Outcome::UpToDate);
        }
        // Rolled back before: only a newer release is tried again.
        if self.store.is_rejected(&m.version) {
            return Ok(Outcome::UpToDate);
        }
        let bytes = self.hub.download(&m.url)?;
        m.check_bytes(&bytes)?;
        if self.kind == Kind::Payload && crate::mark::is_launcher_exe(&bytes) {
            // The migration release sits on the plain release line: keep the current payload
            // and do not download it again until a newer release (RT-3075).
            self.store.reject(&m.version)?;
            return Err(Error::Manifest(format!(
                "{} is a launcher exe, not a payload: kept the current payload",
                m.version
            )));
        }
        self.store.stage(&m.version, &bytes)?;
        self.store.flip(&m.version)?;
        if !self.health.healthy(&m.version) {
            // Previous is current again; the bad version is dropped so it is not retried
            // from disk. The failure is reported to the caller.
            self.store.rollback()?;
            let keep: Vec<String> = self.store.current().into_iter().collect();
            self.store.prune(&keep)?;
            self.store.reject(&m.version)?;
            return Err(Error::Unhealthy(format!(
                "{} failed its health check, rolled back",
                m.version
            )));
        }
        let mut keep: Vec<String> = self
            .store
            .current()
            .into_iter()
            .chain(self.store.previous())
            .collect();
        keep.truncate(KEEP_VERSIONS);
        self.store.prune(&keep)?;
        self.last_published = m.published_at;
        Ok(Outcome::Applied(m.version))
    }
}
