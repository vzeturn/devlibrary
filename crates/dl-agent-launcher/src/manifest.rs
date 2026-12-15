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

/// A manifest whose signature was checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    /// The package.
    pub manifest: PackageManifest,
    /// The signed `required` flag (always true for the flat format, which has none).
    pub required: bool,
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
    /// The release keys compiled into this build: `DL_AGENT_RELEASE_KEYS="id:base64,..."`, the
    /// same variable (and keys) as the 1.x agent. Empty means every manifest is refused.
    pub fn embedded() -> Result<TrustedKeys, Error> {
        TrustedKeys::from_spec(option_env!("DL_AGENT_RELEASE_KEYS").unwrap_or(""))
    }

    /// Parses `id:base64` entries separated by commas.
    pub fn from_spec(spec: &str) -> Result<TrustedKeys, Error> {
        let mut keys = TrustedKeys::default();
        for entry in spec.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let bad = || Error::Signature("malformed release key entry".into());
            let (id, b64) = entry.split_once(':').ok_or_else(bad)?;
            let raw: [u8; 32] = B64
                .decode(b64.trim())
                .ok()
                .and_then(|v| v.try_into().ok())
                .ok_or_else(bad)?;
            keys = keys.with_key(id.trim(), &raw)?;
        }
        Ok(keys)
    }

    /// Whether no key is trusted.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn key(&self, key_id: &str) -> Result<&VerifyingKey, Error> {
        self.0
            .iter()
            .find(|(id, _)| id == key_id)
            .map(|(_, k)| k)
            .ok_or_else(|| Error::Signature(format!("unknown release key {key_id:?}")))
    }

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
        let key = trusted.key(&self.key_id)?;
        key.verify(&self.signing_bytes(), &self.signature)
            .map_err(|_| Error::Signature("bad signature".into()))
    }

    /// Parses and verifies what the hub serves: the release manifest `go run -C tools/dlops . rel`
    /// signs (`artifacts` list, signed `kind`, absent = payload), picking the build for `target`
    /// (else `any`), or the flat package manifest. In the first case `signature` covers the
    /// whole release document, so it cannot be re-checked with [`PackageManifest::verify`].
    pub fn open(text: &str, target: &str, trusted: &TrustedKeys) -> Result<Verified, Error> {
        let bad = |m: &str| Error::Manifest(m.into());
        let mut v = dl_json::parse(text).map_err(|e| Error::Manifest(e.to_string()))?;
        if v.get("artifacts").is_none() {
            let manifest = PackageManifest::parse(text)?;
            manifest.verify(trusted)?;
            return Ok(Verified {
                manifest,
                required: true,
            });
        }
        // The signature covers the compact JSON of every other field, in the signer's order.
        let signature: [u8; SIGNATURE_LEN] = v
            .as_object_mut()
            .and_then(|o| o.remove("signature"))
            .as_ref()
            .and_then(Value::as_str)
            .and_then(|s| B64.decode(s).ok())
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Signature("missing or malformed signature".into()))?;
        let s = |v: &Value, k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| Error::Manifest(format!("missing {k}")))
        };
        let key_id = s(&v, "key_id")?;
        trusted
            .key(&key_id)?
            .verify(dl_json::to_string(&v).as_bytes(), &signature)
            .map_err(|_| Error::Signature("bad signature".into()))?;
        let kind = match v.get("kind").and_then(Value::as_str) {
            None | Some("payload") => Kind::Payload,
            Some("content") => Kind::Content,
            Some("launcher") => Kind::Launcher,
            Some(o) => return Err(Error::Manifest(format!("unknown kind {o:?}"))),
        };
        let artifacts = v
            .get("artifacts")
            .and_then(Value::as_array)
            .ok_or_else(|| bad("artifacts is not a list"))?;
        let of = |t: &str| {
            artifacts
                .iter()
                .find(|a| a.get("target").and_then(Value::as_str) == Some(t))
        };
        let a = of(target)
            .or_else(|| of("any"))
            .ok_or_else(|| Error::Manifest(format!("no artifact for {target}")))?;
        let n = |v: &Value, k: &str| {
            v.get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| Error::Manifest(format!("missing {k}")))
        };
        let version = s(&v, "version")?;
        parse_version(&version)?;
        let manifest = PackageManifest {
            product: s(&v, "product")?,
            kind,
            channel: s(&v, "channel")?,
            version,
            published_at: n(&v, "published_at")?,
            url: s(a, "url")?,
            sha256: dl_encoding::hex::decode_array::<32>(&s(a, "sha256")?)
                .map_err(|_| bad("artifact sha256"))?,
            size: n(a, "size")?,
            key_id,
            signature,
        };
        Ok(Verified {
            manifest,
            required: v.get("required").and_then(Value::as_bool).unwrap_or(false),
        })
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
