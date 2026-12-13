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

    /// Adds the keys of an `id:base64,id2:base64` list, the form a release build embeds
    /// (`DL_AGENT_RELEASE_KEYS`, as for 1.x). A malformed entry is an error.
    pub fn with_list(mut self, list: &str) -> Result<TrustedKeys, Error> {
        for entry in list.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let (id, b64) = entry
                .split_once(':')
                .ok_or_else(|| Error::Signature("release key: expected id:base64".into()))?;
            let raw: [u8; 32] = B64
                .decode(b64.trim())
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or_else(|| Error::Signature(format!("release key {id}: not 32 bytes")))?;
            self = self.with_key(id.trim(), &raw)?;
        }
        Ok(self)
    }

    fn key(&self, key_id: &str) -> Result<&VerifyingKey, Error> {
        self.0
            .iter()
            .find(|(id, _)| id == key_id)
            .map(|(_, k)| k)
            .ok_or_else(|| Error::Signature(format!("unknown release key {key_id:?}")))
    }

    /// Whether no key is trusted (every manifest is then refused).
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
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

/// The release target of this build (`windows-x86_64`, `windows7-x86_64`, ...), matching
/// `dl_agent::current_target`.
pub fn current_target() -> String {
    let os = if cfg!(all(target_vendor = "win7", windows)) {
        "windows7"
    } else {
        std::env::consts::OS
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

/// Whether a signed release manifest is marked `required`. Only meaningful after
/// [`PackageManifest::open`] accepted the same text.
pub(crate) fn release_required(text: &str) -> bool {
    dl_json::parse(text)
        .ok()
        .and_then(|v| v.get("required").and_then(Value::as_bool))
        .unwrap_or(false)
}

impl PackageManifest {
    /// Parses and verifies either format: the launcher's own manifest, or the release
    /// manifest `scripts/release/rel.sh` signs and the hub serves (`artifacts` per target).
    pub fn open(text: &str, trusted: &TrustedKeys) -> Result<PackageManifest, Error> {
        let v = dl_json::parse(text).map_err(|e| Error::Manifest(e.to_string()))?;
        if v.get("artifacts").is_none() {
            let m = PackageManifest::parse(text)?;
            m.verify(trusted)?;
            return Ok(m);
        }
        PackageManifest::open_release(v, trusted)
    }

    /// The release format. The signature covers the compact JSON of every other field, in
    /// the published order. A release without a signed `kind` is the 1.x agent line and is
    /// never installed by the launcher; staged rollouts and `min_version` are not
    /// implemented here, so such a release is refused rather than installed early.
    fn open_release(mut v: Value, trusted: &TrustedKeys) -> Result<PackageManifest, Error> {
        let bad = |m: &str| Error::Manifest(m.to_string());
        let signature = v
            .as_object_mut()
            .and_then(|o| o.remove("signature"))
            .and_then(|s| s.as_str().map(str::to_string))
            .ok_or_else(|| bad("missing signature"))?;
        let signature: [u8; SIGNATURE_LEN] = B64
            .decode(signature)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Signature("bad signature encoding".into()))?;
        let key_id = v
            .get("key_id")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("missing key_id"))?;
        trusted
            .key(key_id)?
            .verify(dl_json::to_string(&v).as_bytes(), &signature)
            .map_err(|_| Error::Signature("bad signature".into()))?;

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
        if n("rollout_percent")? < 100 {
            return Err(bad("staged rollout is not supported by the launcher yet"));
        }
        if v.get("min_version").is_some_and(|m| m.as_str().is_some()) {
            return Err(bad("min_version is not supported by the launcher yet"));
        }
        let version = s("version")?;
        parse_version(&version)?;
        let target = current_target();
        let a = v
            .get("artifacts")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter().find(|a| {
                    a.get("target")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t == target || t == "any")
                })
            })
            .ok_or_else(|| Error::Manifest(format!("no artifact for {target}")))?;
        let f = |k: &str| {
            a.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| Error::Manifest(format!("artifact: missing {k}")))
        };
        // Per-kind releases are stored on the hub as product `<product>-<kind>`.
        let product = s("product")?;
        let product = product
            .strip_suffix(&format!("-{}", kind.as_str()))
            .map_or_else(|| product.clone(), str::to_string);
        Ok(PackageManifest {
            product,
            kind,
            channel: s("channel")?,
            version,
            published_at: n("published_at")?,
            url: f("url")?,
            sha256: dl_encoding::hex::decode_array::<32>(f("sha256")?)
                .map_err(|_| bad("artifact: bad sha256"))?,
            size: a
                .get("size")
                .and_then(Value::as_u64)
                .ok_or_else(|| bad("artifact: missing size"))?,
            key_id: s("key_id")?,
            signature,
        })
    }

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
