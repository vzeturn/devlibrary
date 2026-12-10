//! The SMILE ops engine of dl-agent (RT-2055 R1).
//!
//! Extracted from `dl-agent-pms`: the op wire frames ([`wire`]), the manifest and registry
//! ([`ops`]), the executor against SQL Server ([`exec`], [`db`]), the replay journal
//! ([`journal`]) and the logger and telemetry they share. `dl-agent-pms` re-exports every
//! module so its paths and its hello stay byte-identical. Module crates (einvoice,
//! membership, arrival, pda-sync) will call the engine through the same executor.
//!
//! RT-2055 R1 adds, without any module calling them yet: the registered statement call kind
//! ([`stmt`], E1), the transaction scope API ([`exec::tx`], E2), the in-transaction
//! idempotency log ([`txlog`], E3), provisioning ops ([`provision`], E4) and the type and
//! name fixes of E5 ([`stmt::StmtParamType`]).

pub mod ctx;
pub mod db;
pub mod exec;
pub mod journal;
pub mod json;
pub mod log;
pub mod minire;
pub mod ops;
pub mod pat;
pub mod pins;
pub mod provision;
pub mod registry;
pub mod stmt;
pub mod telemetry;
pub mod txlog;
pub mod wire;

/// Lower-case hex SHA-256.
pub fn sha256_hex(data: &[u8]) -> String {
    use dl_hash::{Digest, Sha256};
    dl_encoding::hex::encode(Sha256::digest(data))
}
