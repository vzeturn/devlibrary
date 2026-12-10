//! Provisioning ops (RT-2055 E4): install procedures and tables a module needs on the
//! customer database (the arrival bundle of srCI_* procs, the einvoice MMEI_* set, the
//! SA_ layer of dl-agent-smile-shared, PDA grants and DDL).
//!
//! This is the only path that writes to a customer database by design, and it is kept
//! apart from the op executor: a [`ProvisionExecutor`] does not implement
//! [`crate::exec::Executor`], so no wire frame can reach it; it runs on pools of a
//! privileged identity the module owns; and a provision op is applied only when the
//! marker (a database extended property holding the hash of every script text) differs, so
//! a second run is a no-op and an edited text is installed exactly once.

use std::collections::BTreeMap;
use std::fmt;

use crate::ctx::Ctx;
use crate::db::{DbError, Pools};
use crate::ops::TARGET_DBS;

/// One script of a provision op: a single T-SQL batch (no `GO`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionScript {
    /// The script id (for the report and the pin).
    pub id: String,
    /// The batch text.
    pub text: String,
}

impl ProvisionScript {
    /// A script.
    pub fn new(id: &str, text: &str) -> ProvisionScript {
        ProvisionScript {
            id: id.to_owned(),
            text: text.to_owned(),
        }
    }

    /// Lower-case hex sha256 of the text with LF line endings.
    pub fn sha256(&self) -> String {
        crate::sha256_hex(self.text.replace("\r\n", "\n").as_bytes())
    }
}

/// A named set of scripts installed together on one database family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionOp {
    /// The op name, e.g. `fo.ciBundle.install`.
    pub name: String,
    /// The family it installs on (`SMILE_FO`, `SMILE_POS`, `SMILE_BO`).
    pub family: String,
    /// The extended property that holds the marker hash.
    pub marker_property: String,
    /// The scripts, applied in order in one transaction.
    pub scripts: Vec<ProvisionScript>,
}

/// A provision op is not acceptable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionError(pub String);

impl fmt::Display for ProvisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "provision: {}", self.0)
    }
}

impl std::error::Error for ProvisionError {}

impl ProvisionOp {
    /// An op of `scripts` on `family` marked by `marker_property`.
    ///
    /// # Errors
    /// Unknown family, no scripts, an empty or duplicate script, or a marker name that is
    /// not a plain identifier.
    pub fn new(
        name: &str,
        family: &str,
        marker_property: &str,
        scripts: Vec<ProvisionScript>,
    ) -> Result<ProvisionOp, ProvisionError> {
        let bad = |m: String| Err(ProvisionError(format!("{name}: {m}")));
        if !TARGET_DBS.contains(&family) {
            return bad(format!("family {family} is not a SMILE database"));
        }
        if scripts.is_empty() {
            return bad("no scripts".into());
        }
        if marker_property.is_empty()
            || marker_property.len() > 100
            || !marker_property
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'.')
        {
            return bad("marker property must match [A-Za-z0-9_.]{1,100}".into());
        }
        let mut seen = Vec::new();
        for s in &scripts {
            if s.text.trim().is_empty() || s.text.contains('\0') {
                return bad(format!("script {} is empty or has a NUL", s.id));
            }
            if seen.contains(&s.id) {
                return bad(format!("script {} is listed twice", s.id));
            }
            seen.push(s.id.clone());
        }
        Ok(ProvisionOp {
            name: name.to_owned(),
            family: family.to_owned(),
            marker_property: marker_property.to_owned(),
            scripts,
        })
    }

    /// The marker: sha256 over `id:sha256` lines of every script, in order.
    pub fn marker_hash(&self) -> String {
        let mut s = String::new();
        for sc in &self.scripts {
            s.push_str(&format!("{}:{}\n", sc.id, sc.sha256()));
        }
        crate::sha256_hex(s.as_bytes())
    }

    /// One pin line per script: `op\tid\tfamily\tsha256`.
    pub fn pin_lines(&self) -> Vec<String> {
        self.scripts
            .iter()
            .map(|s| format!("{}\t{}\t{}\t{}", self.name, s.id, self.family, s.sha256()))
            .collect()
    }
}

/// What an apply did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// The marker already equals the hash; nothing ran.
    Current,
    /// The scripts ran and the marker was written.
    Installed {
        /// How many scripts ran.
        scripts: usize,
    },
}

/// A failed apply.
#[derive(Debug)]
pub enum ApplyError {
    /// No privileged pool is configured for the family.
    NoConnection(String),
    /// The database refused a step; the transaction was rolled back.
    Db(DbError),
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::NoConnection(fam) => write!(f, "no privileged connection for {fam}"),
            ApplyError::Db(e) => write!(f, "database: {e}"),
        }
    }
}

impl std::error::Error for ApplyError {}

impl From<DbError> for ApplyError {
    fn from(e: DbError) -> ApplyError {
        ApplyError::Db(e)
    }
}

/// Applies provision ops on privileged pools. It is not an [`crate::exec::Executor`] and
/// nothing in the wire layer can name it.
pub struct ProvisionExecutor {
    /// One privileged pool per family.
    pub pools: Pools,
}

impl ProvisionExecutor {
    /// Reads the marker the database holds for `op` (empty when never installed).
    ///
    /// # Errors
    /// No connection, or the database refused the read.
    pub fn installed_marker(
        &self,
        ctx: &Ctx,
        op: &ProvisionOp,
    ) -> Result<Option<String>, ApplyError> {
        let pool = self.pool(op)?;
        let mut conn = pool.get(ctx)?;
        let p = [dl_tds::Param::new("name", op.marker_property.as_str())];
        let r = conn.query(ctx, MARKER_READ, &p)?;
        let mut out = None;
        for rs in r.sets() {
            if let Some(row) = rs.rows().first()
                && let Some(dl_tds::Value::String(s)) = row.values().first()
            {
                out = Some(s.clone());
            }
        }
        Ok(out)
    }

    /// Installs `op` unless its marker is current: every script in one transaction, then
    /// the marker.
    ///
    /// # Errors
    /// No connection, or a script failed (nothing is installed then).
    pub fn apply(&self, ctx: &Ctx, op: &ProvisionOp) -> Result<Applied, ApplyError> {
        self.apply_with(ctx, op, false)
    }

    /// As [`ProvisionExecutor::apply`] but runs the scripts even when the marker is current:
    /// the self-heal of an object that was dropped behind the marker's back (the einvoice
    /// write-back procedure after error 2812).
    ///
    /// # Errors
    /// As [`ProvisionExecutor::apply`].
    pub fn apply_forced(&self, ctx: &Ctx, op: &ProvisionOp) -> Result<Applied, ApplyError> {
        self.apply_with(ctx, op, true)
    }

    fn apply_with(&self, ctx: &Ctx, op: &ProvisionOp, force: bool) -> Result<Applied, ApplyError> {
        let want = op.marker_hash();
        if !force && self.installed_marker(ctx, op)?.as_deref() == Some(want.as_str()) {
            return Ok(Applied::Current);
        }
        let pool = self.pool(op)?;
        let mut conn = pool.get(ctx)?;
        conn.batch(ctx, "BEGIN TRANSACTION")?;
        let run = (|| -> Result<(), DbError> {
            for s in &op.scripts {
                conn.batch(ctx, &s.text)?;
            }
            let p = [
                dl_tds::Param::new("name", op.marker_property.as_str()),
                dl_tds::Param::new("value", want.as_str()),
            ];
            conn.query(ctx, MARKER_WRITE, &p)?;
            conn.batch(ctx, "COMMIT TRANSACTION")?;
            Ok(())
        })();
        if let Err(e) = run {
            let bg = Ctx::background().with_timeout(std::time::Duration::from_secs(10));
            let _ = conn.batch(&bg, "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION");
            return Err(e.into());
        }
        Ok(Applied::Installed {
            scripts: op.scripts.len(),
        })
    }

    fn pool(&self, op: &ProvisionOp) -> Result<&std::sync::Arc<crate::db::Pool>, ApplyError> {
        self.pools
            .get(op.family.as_str())
            .ok_or_else(|| ApplyError::NoConnection(op.family.clone()))
    }
}

const MARKER_READ: &str = "SELECT CAST(value AS nvarchar(128)) AS Hash \
    FROM sys.extended_properties WHERE class = 0 AND name = @name";

const MARKER_WRITE: &str = "IF EXISTS (SELECT 1 FROM sys.extended_properties WHERE class = 0 AND name = @name) \
    EXEC sp_updateextendedproperty @name = @name, @value = @value \
    ELSE EXEC sp_addextendedproperty @name = @name, @value = @value";

/// The pin file of provision ops: every script line, sorted.
pub fn pin_file(ops: &[ProvisionOp]) -> String {
    let mut lines: BTreeMap<String, ()> = BTreeMap::new();
    for o in ops {
        for l in o.pin_lines() {
            lines.insert(l, ());
        }
    }
    lines.keys().map(|l| format!("{l}\n")).collect()
}

#[cfg(test)]
mod tests;
