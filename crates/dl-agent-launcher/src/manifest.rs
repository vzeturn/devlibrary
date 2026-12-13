//! Signed payload manifest: one package (binary payload or content pack) per manifest.
//! Same scheme as the 1.x release manifest: Ed25519 over the compact JSON of every field
//! but `signature`; the package bytes are bound by `sha256` and `size`.

use dl_ed25519::{SIGNATURE_LEN, SigningKey, VerifyingKey};
use dl_encoding::base64::STANDARD as B64;
use dl_hash::{Digest, Sha256};
use dl_json::{Value, json};

use crate::Error;

/// What a package carries; each kind has its own channel and pointer in the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Agent payload binaries (the child process the launcher supervises).
    Payload,
    /// Content pack: SQL schema/data, guides, templates.
    Content,
    /// The launcher (service binary) itself; rare, guarded, see `selfupdate`.
    Launcher,
}

impl Kind {
    /// Wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Payload => "payload",
            Kind::Content => "content",
            Kind::Launcher => "launcher",
        }
    }
}

/// A signed package description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageManifest {
    /// Product, `"dl-agent"`.
    pub product: String,
    /// Package kind.
    pub kind: Kind,
    /// Release channel (`stable`, `canary`).
    pub channel: String,
    /// Package version, `MAJOR.MINOR.PATCH`.
    pub version: String,
    /// Publication time (Unix seconds); older than the last accepted is refused.
    pub published_at: u64,
    /// Download URL of the package.
    pub url: String,
    /// SHA-256 of the package bytes.
    pub sha256: [u8; 32],
    /// Package size in bytes.
    pub size: u64,
    /// Release key id.
    pub key_id: String,
    /// Ed25519 signature over [`PackageManifest::signing_bytes`].
    pub signature: [u8; SIGNATURE_LEN],
}

/// Release public keys the launcher trusts, by id (rotation = several entries).
#[derive(Clone, Debug, Default)]
pub struct TrustedKeys(Vec<(String, VerifyingKey)>);

impl TrustedKeys {
    /// Adds a key from its raw 32 bytes.
    pub fn with_key(mut self, key_id: &str, raw: &[u8; 32]) -> Result<TrustedKeys, Error> {
        let k = VerifyingKey::from_bytes(raw)
            .map_err(|e| Error::Signature(format!("key {key_id}: {e}")))?;
        self.0.push((key_id.to_string(), k));
        Ok(self)
    }
}

/// Parses `MAJOR.MINOR.PATCH` into a comparable tuple.
pub fn parse_version(v: &str) -> Result<(u64, u64, u64), Error> {
    let bad = || Error::Manifest(format!("bad version {v:?}"));
    let mut it = v.split('.');
    let mut n = || it.next().ok_or_else(bad)?.parse::<u64>().map_err(|_| bad());
    let t = (n()?, n()?, n()?);
    if it.next().is_some() {
        return Err(bad());
    }
    Ok(t)
}

impl PackageManifest {
    fn body(&self) -> Value {
        json!({
            "product": self.product,
            "kind": self.kind.as_str(),
            "channel": self.channel,
            "version": self.version,
            "published_at": self.published_at,
            "url": self.url,
            "sha256": dl_encoding::hex::encode(self.sha256),
            "size": self.size,
            "key_id": self.key_id,
        })
    }

    /// The bytes the signature covers.
    pub fn signing_bytes(&self) -> Vec<u8> {
        dl_json::to_string(&self.body()).into_bytes()
    }

    /// Signs in place.
    pub fn sign(&mut self, key_id: &str, key: &SigningKey) {
        self.key_id = key_id.to_string();
        self.signature = key.sign(&self.signing_bytes());
    }

    /// Serialises with the signature.
    pub fn to_json(&self) -> String {
        let mut v = self.body();
        if let Some(o) = v.as_object_mut() {
            o.insert("signature", B64.encode(self.signature));
        }
        dl_json::to_string(&v)
    }

    /// Parses without verifying.
    pub fn parse(text: &str) -> Result<PackageManifest, Error> {
        let v = dl_json::parse(text).map_err(|e| Error::Manifest(e.to_string()))?;
        let s = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| Error::Manifest(format!("missing {k}")))
        };
        let n = |k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| Error::Manifest(format!("missing {k}")))
        };
        let kind = match s("kind")?.as_str() {
            "payload" => Kind::Payload,
            "content" => Kind::Content,
            "launcher" => Kind::Launcher,
            o => return Err(Error::Manifest(format!("unknown kind {o:?}"))),
        };
        let version = s("version")?;
        parse_version(&version)?;
        let sha256 = dl_encoding::hex::decode_array::<32>(s("sha256")?)
            .map_err(|_| Error::Manifest("sha256".into()))?;
        let signature: [u8; SIGNATURE_LEN] = B64
            .decode(s("signature")?)
            .map_err(|_| Error::Manifest("signature encoding".into()))?
            .try_into()
            .map_err(|_| Error::Manifest("signature length".into()))?;
        Ok(PackageManifest {
            product: s("product")?,
            kind,
            channel: s("channel")?,
            version,
            published_at: n("published_at")?,
            url: s("url")?,
            sha256,
            size: n("size")?,
            key_id: s("key_id")?,
            signature,
        })
    }

    /// Checks the signature against the trusted keys.
    pub fn verify(&self, trusted: &TrustedKeys) -> Result<(), Error> {
        let key = trusted
            .0
            .iter()
            .find(|(id, _)| *id == self.key_id)
            .map(|(_, k)| k)
            .ok_or_else(|| Error::Signature(format!("unknown release key {:?}", self.key_id)))?;
        key.verify(&self.signing_bytes(), &self.signature)
            .map_err(|_| Error::Signature("bad signature".into()))
    }

    /// Checks downloaded bytes against the signed size and hash.
    pub fn check_bytes(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() as u64 != self.size {
            return Err(Error::Hash(format!(
                "size {} != {}",
                bytes.len(),
                self.size
            )));
        }
        if !dl_hash::ct_eq(&Sha256::digest(bytes), &self.sha256) {
            return Err(Error::Hash("sha256 mismatch".into()));
        }
        Ok(())
    }
}
