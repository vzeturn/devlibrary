//! Zero-touch SQL setup (port of `Bootstrap/SqlBootstrapper.cs`): find the POS database,
//! check the server, verify the vendor schema fingerprint, then idempotently create the
//! least-privilege `pda_sync` login and the additive `Pda_Sync*` tables, and apply the
//! grants. The scripts are the C# embedded resources, included unchanged.

use super::admin::SqlAdmin;
use super::discovery::SqlInstanceDiscovery;
use super::error::{Error, Result};
use super::fingerprint::SchemaFingerprint;
use super::grant_columns::fit_step;
use super::models::{BootstrapReport, BootstrapStep, SqlInstance, StepKind, StepOutcome};
use super::preflight::{SqlPreflight, check_server};
use crate::config::{AgentError, codes};
use crate::reporting::log::{Exception, Logger, Value};
use crate::security::{SharedSecretStore, names};
use crate::util::ctx::Ctx;
use crate::util::stj::eq_ignore_case;
use std::sync::Arc;

/// `ILogger<SqlBootstrapper>`.
pub const CATEGORY: &str = "MM.PdaOrder.SyncAgent.Bootstrap.SqlBootstrapper";
/// The database tried first.
pub const DEFAULT_DATABASE: &str = "SMILE_POS";
/// The runtime login.
pub const LOGIN_NAME: &str = "pda_sync";
const SYSTEM_DATABASES: [&str; 4] = ["master", "model", "msdb", "tempdb"];
/// The alphabet of the generated `pda_sync` password.
pub const PASSWORD_ALPHABET: &str = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";

const fn step(
    id: &'static str,
    kind: StepKind,
    object_name: &'static str,
    resource_name: &'static str,
    server_level: bool,
) -> BootstrapStep {
    BootstrapStep {
        id,
        kind,
        object_name,
        resource_name,
        server_level,
    }
}

/// The steps in order (`SqlBootstrapper.Steps`).
pub const STEPS: [BootstrapStep; 35] = [
    step(
        "login",
        StepKind::Login,
        LOGIN_NAME,
        "Sql.010_login.sql",
        true,
    ),
    step(
        "user",
        StepKind::User,
        LOGIN_NAME,
        "Sql.020_user.sql",
        false,
    ),
    step(
        "command_log",
        StepKind::Table,
        "Pda_SyncCommandLog",
        "Sql.030_command_log.sql",
        false,
    ),
    step(
        "sync_state",
        StepKind::Table,
        "Pda_SyncState",
        "Sql.040_sync_state.sql",
        false,
    ),
    step(
        "grants",
        StepKind::Grants,
        LOGIN_NAME,
        "Sql.050_grants.sql",
        false,
    ),
    step(
        "command_grants",
        StepKind::CommandGrants,
        LOGIN_NAME,
        "Sql.060_command_grants.sql",
        false,
    ),
    step(
        "order_grants",
        StepKind::OrderGrants,
        LOGIN_NAME,
        "Sql.070_order_grants.sql",
        false,
    ),
    step(
        "order_grants_ow1c",
        StepKind::OrderGrantsOw1c,
        LOGIN_NAME,
        "Sql.080_order_grants_ow1c.sql",
        false,
    ),
    step(
        "order_grants_ow1e",
        StepKind::OrderGrantsOw1e,
        LOGIN_NAME,
        "Sql.090_order_grants_ow1e.sql",
        false,
    ),
    step(
        "sequence_grants",
        StepKind::SequenceGrants,
        LOGIN_NAME,
        "Sql.100_sequence_grants.sql",
        false,
    ),
    // RT-1427: the master.upsert grants (ADR 0147) and those of its entity cashier
    // (ADR 0150), as the .NET agent.
    step(
        "master_grants",
        StepKind::MasterGrants,
        LOGIN_NAME,
        "Sql.110_master_grants.sql",
        false,
    ),
    step(
        "cashier_master_grants",
        StepKind::CashierMasterGrants,
        LOGIN_NAME,
        "Sql.120_cashier_master_grants.sql",
        false,
    ),
    // RT-1427: the txn.snapshot table and grants (ADR 0159) and the keyed StoreKey column
    // (ADR 0160) the shift verbs use, as the .NET agent.
    step(
        "txn_applied",
        StepKind::TxnApplied,
        "Pda_TxnApplied",
        "Sql.130_txn_applied.sql",
        false,
    ),
    step(
        "txn_grants",
        StepKind::TxnGrants,
        LOGIN_NAME,
        "Sql.140_txn_grants.sql",
        false,
    ),
    step(
        "txn_store_key",
        StepKind::TxnStoreKey,
        "Pda_TxnApplied",
        "Sql.145_txn_store_key.sql",
        false,
    ),
    // RT-1427: the shift, cash and room-charge verbs' 150 and 160, as the .NET agent.
    step(
        "txn_shift_grants",
        StepKind::TxnShiftGrants,
        LOGIN_NAME,
        "Sql.150_txn_shift_grants.sql",
        false,
    ),
    step(
        "fo_room_charge_grants",
        StepKind::FoRoomChargeGrants,
        LOGIN_NAME,
        "Sql.160_fo_room_charge_grants.sql",
        false,
    ),
    // RT-1427: the stock verbs' table and SMILE_BO grants (170..177), as the .NET agent.
    step(
        "txn_stock",
        StepKind::Table,
        "Pda_TxnStockHeld",
        "Sql.170_txn_stock.sql",
        false,
    ),
    step(
        "bo_stock_grants",
        StepKind::BoStockGrants,
        LOGIN_NAME,
        "Sql.175_bo_stock_grants.sql",
        false,
    ),
    step(
        "bo_count_grants",
        StepKind::BoCountGrants,
        LOGIN_NAME,
        "Sql.176_bo_count_grants.sql",
        false,
    ),
    step(
        "bo_receipt_grants",
        StepKind::BoReceiptGrants,
        LOGIN_NAME,
        "Sql.177_bo_receipt_grants.sql",
        false,
    ),
    step(
        "money_grants",
        StepKind::MoneyGrants,
        LOGIN_NAME,
        "Sql.180_money_grants.sql",
        false,
    ),
    step(
        "fo_inhouse_grants",
        StepKind::FoInhouseGrants,
        LOGIN_NAME,
        "Sql.190_fo_inhouse_grants.sql",
        false,
    ),
    step(
        "post_to_smile_grants",
        StepKind::PostToSmileGrants,
        LOGIN_NAME,
        "Sql.195_post_to_smile_grants.sql",
        false,
    ),
    // RT-1425: order.po_number (RT-1413) writes the check guest to tmpInvoice.PONumber.
    step(
        "po_number_grants",
        StepKind::PoNumberGrants,
        LOGIN_NAME,
        "Sql.200_po_number_grants.sql",
        false,
    ),
    // RT-1558 S033b (ADR 0208): the money card verbs' table and column grants.
    step(
        "money_card_grants",
        StepKind::MoneyCardGrants,
        LOGIN_NAME,
        "Sql.220_money_card_grants.sql",
        false,
    ),
    // RT-1558 S032 (ADR 0207): fo.guest_picture reads AdditionalName and ProfilePicture.
    step(
        "fo_picture_grants",
        StepKind::FoPictureGrants,
        LOGIN_NAME,
        "Sql.230_fo_picture_grants.sql",
        false,
    ),
    // RT-1558 S027 (ADR 0217): txn.fo_post_batch keeps its post keys in the agent's own table
    // and reads the Front Office base currency and hotel date.
    step(
        "fo_post_log",
        StepKind::Table,
        "Pda_FoPostLog",
        "Sql.240_fo_post_log.sql",
        false,
    ),
    step(
        "fo_post_grants",
        StepKind::FoPostGrants,
        LOGIN_NAME,
        "Sql.245_fo_post_grants.sql",
        false,
    ),
    // RT-1558 S031: txn.ar_post_invoice keeps its post keys in the agent's own table and writes
    // the A/R invoice in the AR database.
    step(
        "ar_post_log",
        StepKind::Table,
        "Pda_ArPostLog",
        "Sql.250_ar_post_log.sql",
        false,
    ),
    step(
        "ar_post_grants",
        StepKind::ArPostGrants,
        LOGIN_NAME,
        "Sql.255_ar_post_grants.sql",
        false,
    ),
    // RT-1751 (ADR 0233 / 0235): the meal verbs read the Front Office package and group tables
    // and write dbo.POSMealCheck.
    step(
        "meal_grants",
        StepKind::MealGrants,
        LOGIN_NAME,
        "Sql.260_meal_grants.sql",
        false,
    ),
    // RT-1772 (ADR 0239): the A/R corrections. Numbered 280/285 here: script 260 is the meal
    // grants in this agent (the PDA repo agent numbers its copies 260/265).
    step(
        "ar_correction_log",
        StepKind::Table,
        "Pda_ArCorrectionLog",
        "Sql.280_ar_correction_log.sql",
        false,
    ),
    step(
        "ar_correction_grants",
        StepKind::ArCorrectionGrants,
        LOGIN_NAME,
        "Sql.285_ar_correction_grants.sql",
        false,
    ),
    // RT-1429 (reverts RT-1425): last, after every narrow grant above, drops pda_sync from
    // db_datawriter (and db_datareader on SMILE_FO / SMILE_BO) and revokes the database-wide EXECUTE on the POS
    // database, SMILE_FO and SMILE_BO (agent-run, idempotent, no data touched).
    step(
        "narrow_full_rw",
        StepKind::NarrowFullRw,
        LOGIN_NAME,
        "Sql.270_narrow_full_rw.sql",
        false,
    ),
];

/// The embedded scripts by C# resource name.
const SCRIPTS: [(&str, &str); 35] = [
    (
        "Sql.010_login.sql",
        include_str!("../../assets/sql/010_login.sql"),
    ),
    (
        "Sql.020_user.sql",
        include_str!("../../assets/sql/020_user.sql"),
    ),
    (
        "Sql.030_command_log.sql",
        include_str!("../../assets/sql/030_command_log.sql"),
    ),
    (
        "Sql.040_sync_state.sql",
        include_str!("../../assets/sql/040_sync_state.sql"),
    ),
    (
        "Sql.050_grants.sql",
        include_str!("../../assets/sql/050_grants.sql"),
    ),
    (
        "Sql.060_command_grants.sql",
        include_str!("../../assets/sql/060_command_grants.sql"),
    ),
    (
        "Sql.070_order_grants.sql",
        include_str!("../../assets/sql/070_order_grants.sql"),
    ),
    (
        "Sql.080_order_grants_ow1c.sql",
        include_str!("../../assets/sql/080_order_grants_ow1c.sql"),
    ),
    (
        "Sql.090_order_grants_ow1e.sql",
        include_str!("../../assets/sql/090_order_grants_ow1e.sql"),
    ),
    (
        "Sql.100_sequence_grants.sql",
        include_str!("../../assets/sql/100_sequence_grants.sql"),
    ),
    (
        "Sql.110_master_grants.sql",
        include_str!("../../assets/sql/110_master_grants.sql"),
    ),
    (
        "Sql.120_cashier_master_grants.sql",
        include_str!("../../assets/sql/120_cashier_master_grants.sql"),
    ),
    (
        "Sql.130_txn_applied.sql",
        include_str!("../../assets/sql/130_txn_applied.sql"),
    ),
    (
        "Sql.140_txn_grants.sql",
        include_str!("../../assets/sql/140_txn_grants.sql"),
    ),
    (
        "Sql.145_txn_store_key.sql",
        include_str!("../../assets/sql/145_txn_store_key.sql"),
    ),
    (
        "Sql.150_txn_shift_grants.sql",
        include_str!("../../assets/sql/150_txn_shift_grants.sql"),
    ),
    (
        "Sql.160_fo_room_charge_grants.sql",
        include_str!("../../assets/sql/160_fo_room_charge_grants.sql"),
    ),
    (
        "Sql.170_txn_stock.sql",
        include_str!("../../assets/sql/170_txn_stock.sql"),
    ),
    (
        "Sql.175_bo_stock_grants.sql",
        include_str!("../../assets/sql/175_bo_stock_grants.sql"),
    ),
    (
        "Sql.176_bo_count_grants.sql",
        include_str!("../../assets/sql/176_bo_count_grants.sql"),
    ),
    (
        "Sql.177_bo_receipt_grants.sql",
        include_str!("../../assets/sql/177_bo_receipt_grants.sql"),
    ),
    (
        "Sql.180_money_grants.sql",
        include_str!("../../assets/sql/180_money_grants.sql"),
    ),
    (
        "Sql.190_fo_inhouse_grants.sql",
        include_str!("../../assets/sql/190_fo_inhouse_grants.sql"),
    ),
    (
        "Sql.195_post_to_smile_grants.sql",
        include_str!("../../assets/sql/195_post_to_smile_grants.sql"),
    ),
    (
        "Sql.200_po_number_grants.sql",
        include_str!("../../assets/sql/200_po_number_grants.sql"),
    ),
    (
        "Sql.230_fo_picture_grants.sql",
        include_str!("../../assets/sql/230_fo_picture_grants.sql"),
    ),
    (
        "Sql.240_fo_post_log.sql",
        include_str!("../../assets/sql/240_fo_post_log.sql"),
    ),
    (
        "Sql.245_fo_post_grants.sql",
        include_str!("../../assets/sql/245_fo_post_grants.sql"),
    ),
    (
        "Sql.250_ar_post_log.sql",
        include_str!("../../assets/sql/250_ar_post_log.sql"),
    ),
    (
        "Sql.255_ar_post_grants.sql",
        include_str!("../../assets/sql/255_ar_post_grants.sql"),
    ),
    (
        "Sql.260_meal_grants.sql",
        include_str!("../../assets/sql/260_meal_grants.sql"),
    ),
    (
        "Sql.280_ar_correction_log.sql",
        include_str!("../../assets/sql/280_ar_correction_log.sql"),
    ),
    (
        "Sql.285_ar_correction_grants.sql",
        include_str!("../../assets/sql/285_ar_correction_grants.sql"),
    ),
    (
        "Sql.270_narrow_full_rw.sql",
        include_str!("../../assets/sql/270_narrow_full_rw.sql"),
    ),
    (
        "Sql.220_money_card_grants.sql",
        include_str!("../../assets/sql/220_money_card_grants.sql"),
    ),
];

/// `SqlBootstrapper.ReadScript`: the embedded script (a UTF-8 BOM dropped, as
/// `StreamReader` does); `None` for an unknown resource.
pub fn read_script(resource_name: &str) -> Option<&'static str> {
    SCRIPTS
        .iter()
        .find(|(n, _)| *n == resource_name)
        .map(|(_, s)| s.strip_prefix('\u{feff}').unwrap_or(s))
}

/// `SqlBootstrapper.ThrowIfBlocked`: the first blocking finding as a coded failure.
pub fn throw_if_blocked(preflight: &SqlPreflight) -> std::result::Result<(), AgentError> {
    match preflight.findings.iter().find(|f| f.is_error()) {
        Some(b) => Err(AgentError::new(b.code.clone(), b.message.clone())),
        None => Ok(()),
    }
}

/// `"Aa1"` and 32 characters of [`PASSWORD_ALPHABET`] from the OS generator.
pub fn generate_password() -> Result<String> {
    let alphabet = PASSWORD_ALPHABET.as_bytes();
    let mut s = String::from("Aa1");
    for _ in 0..32 {
        let i = dl_rand::secure_below(alphabet.len() as u64).map_err(|e| {
            Error::unexpected(
                "System.Security.Cryptography.CryptographicException",
                e.to_string(),
            )
        })?;
        s.push(char::from(alphabet[usize::try_from(i).unwrap_or(0)]));
    }
    Ok(s)
}

/// The SQL bootstrap (`SqlBootstrapper`).
pub struct SqlBootstrapper {
    discovery: Arc<dyn SqlInstanceDiscovery>,
    admin: Arc<dyn SqlAdmin>,
    fingerprint: SchemaFingerprint,
    secrets: SharedSecretStore,
    log: Logger,
}

impl std::fmt::Debug for SqlBootstrapper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlBootstrapper").finish_non_exhaustive()
    }
}

impl SqlBootstrapper {
    /// A bootstrapper over its parts.
    pub fn new(
        discovery: Arc<dyn SqlInstanceDiscovery>,
        admin: Arc<dyn SqlAdmin>,
        fingerprint: SchemaFingerprint,
        secrets: SharedSecretStore,
        log: &Logger,
    ) -> SqlBootstrapper {
        SqlBootstrapper {
            discovery,
            admin,
            fingerprint,
            secrets,
            log: log.for_category(CATEGORY),
        }
    }

    /// The secret store.
    pub fn secrets(&self) -> &SharedSecretStore {
        &self.secrets
    }

    /// Preflight, then the bootstrap; a blocking finding fails before any write, dry run
    /// included (`RunAsync`).
    pub fn run(
        &self,
        dry_run: bool,
        instance_hint: Option<&str>,
        database_hint: Option<&str>,
        ctx: &Ctx,
    ) -> Result<BootstrapReport> {
        let preflight = self.preflight(instance_hint, database_hint, ctx)?;
        throw_if_blocked(&preflight)?;
        self.apply(&preflight, dry_run, ctx)
    }

    /// Read-only: locates the POS database and reads the server (`PreflightAsync`).
    /// Locating failures fail; the server checks are findings.
    pub fn preflight(
        &self,
        instance_hint: Option<&str>,
        database_hint: Option<&str>,
        ctx: &Ctx,
    ) -> Result<SqlPreflight> {
        let (instance, database, score) = self.locate(instance_hint, database_hint, ctx)?;
        let server = self.admin.server_info(&instance, ctx)?;
        let findings = check_server(&instance, &server);
        self.log.info(
            "Using {Instance}/{Database} (schema match {Score:P0}) on SQL Server {SqlVersion} {SqlLevel} ({SqlEdition})",
            &[
                Value::from(instance.server_name.as_str()),
                Value::from(database.as_str()),
                Value::Float(score),
                Value::from(server.product_version.as_str()),
                Value::from(server.product_level.as_str()),
                Value::from(server.edition.as_str()),
            ],
        );
        Ok(SqlPreflight {
            instance,
            database,
            fingerprint_score: score,
            server,
            findings,
        })
    }

    fn stored_password(&self) -> Result<Option<Vec<u8>>> {
        self.secrets
            .load(names::SQL_PASSWORD)
            .map_err(|e| Error::from_secret(&e))
    }

    /// Whether `step` is already in place and reusable. An existing login is only
    /// reusable while the password we hold still signs in: a held password SQL Server
    /// rejects (an earlier run saved it and then failed to set it, RT-0353) gets a reset.
    fn in_place(
        &self,
        instance: &SqlInstance,
        db: &str,
        step: &BootstrapStep,
        ctx: &Ctx,
    ) -> Result<bool> {
        if !self.admin.exists(instance, db, step, ctx)? {
            return Ok(false);
        }
        if step.kind != StepKind::Login {
            return Ok(true);
        }
        let Some(password) = self.stored_password()? else {
            return Ok(false);
        };
        let password = String::from_utf8_lossy(&password).into_owned();
        crate::reporting::scrubber::register(Some(&password));
        let signs_in = self.admin.signs_in(instance, &password, ctx)?;
        if !signs_in {
            self.log.warn(
                "The stored {Login} password is rejected by {Instance}; resetting it",
                &[
                    Value::from(LOGIN_NAME),
                    Value::from(instance.server_name.as_str()),
                ],
            );
        }
        Ok(signs_in)
    }

    /// Runs the login step; a failed run puts the previously held password back, so a
    /// failure never leaves the store with a password SQL Server does not have.
    fn execute_login(
        &self,
        instance: &SqlInstance,
        db: &str,
        step: &BootstrapStep,
        ctx: &Ctx,
    ) -> Result<()> {
        let previous = self.stored_password()?;
        let script = self.render(step)?;
        let Err(e) = self.admin.execute(instance, db, &script, ctx) else {
            return Ok(());
        };
        let restored = match &previous {
            Some(p) => self.secrets.save(names::SQL_PASSWORD, p),
            None => self.secrets.delete(names::SQL_PASSWORD),
        };
        if let Err(r) = restored {
            self.log.error(
                "Could not restore the stored {Login} password after a failed login step: {Error}",
                &[Value::from(LOGIN_NAME), Value::from(r.to_string().as_str())],
            );
        }
        Err(e)
    }

    /// The idempotent steps on a preflighted target; `dry_run` only reports what would
    /// run (`ApplyAsync`).
    pub fn apply(
        &self,
        preflight: &SqlPreflight,
        dry_run: bool,
        ctx: &Ctx,
    ) -> Result<BootstrapReport> {
        if !dry_run {
            throw_if_blocked(preflight)?;
        }
        let instance = &preflight.instance;
        let database = &preflight.database;
        self.log.info(
            "Bootstrap of {Instance}/{Database}{Mode}",
            &[
                Value::from(instance.server_name.as_str()),
                Value::from(database.as_str()),
                Value::from(if dry_run { " [dry-run]" } else { "" }),
            ],
        );
        let mut outcomes = Vec::new();
        let mut columns = None;
        for step in &STEPS {
            let db = if step.server_level {
                "master"
            } else {
                database
            };
            let skip = self.in_place(instance, db, step, ctx)?;
            if skip || dry_run {
                outcomes.push(StepOutcome {
                    id: step.id.to_owned(),
                    skipped: skip,
                    executed: false,
                });
                continue;
            }
            if step.kind == StepKind::Login {
                self.execute_login(instance, db, step, ctx)?;
            } else {
                let script = self.render(step)?;
                let script = fit_step(
                    &*self.admin,
                    &self.log,
                    instance,
                    db,
                    script,
                    &mut columns,
                    ctx,
                )?;
                self.admin.execute(instance, db, &script, ctx)?;
            }
            outcomes.push(StepOutcome {
                id: step.id.to_owned(),
                skipped: false,
                executed: true,
            });
            self.log
                .info("Bootstrap step {Step} applied", &[Value::from(step.id)]);
        }
        Ok(BootstrapReport {
            instance: instance.clone(),
            database: database.clone(),
            dry_run,
            steps: outcomes,
            fingerprint_score: preflight.fingerprint_score,
        })
    }

    fn render(&self, step: &BootstrapStep) -> Result<String> {
        let script = read_script(step.resource_name).ok_or_else(|| {
            Error::unexpected(
                "System.InvalidOperationException",
                format!("Embedded SQL resource '{}' is missing.", step.resource_name),
            )
        })?;
        if step.kind != StepKind::Login {
            return Ok(script.to_owned());
        }
        let password = generate_password()?;
        crate::reporting::scrubber::register(Some(&password));
        // Persisted before use.
        self.secrets
            .save(names::SQL_PASSWORD, password.as_bytes())
            .map_err(|e| Error::from_secret(&e))?;
        Ok(script.replace("{{PASSWORD}}", &password))
    }

    fn locate(
        &self,
        instance_hint: Option<&str>,
        database_hint: Option<&str>,
        ctx: &Ctx,
    ) -> Result<(SqlInstance, String, f64)> {
        let instances = match instance_hint {
            Some(h) if !h.is_empty() => vec![SqlInstance::new(h, "argument")],
            _ => self.discovery.discover(ctx)?,
        };
        if instances.is_empty() {
            return Err(AgentError::new(
                codes::SQL_INSTANCE_NOT_FOUND,
                "No local SQL Server instance was found. Check that the SQL Server service is running.",
            )
            .into());
        }
        let preferred = database_hint.unwrap_or(DEFAULT_DATABASE);
        let mut denied: Option<Error> = None;
        let mut mismatch: Option<AgentError> = None;
        let mut reachable = false;
        for instance in &instances {
            let databases = match self.admin.list_databases(instance, ctx) {
                Ok(d) => d,
                Err(Error::Agent(e))
                    if matches!(
                        e.code(),
                        codes::SQL_NO_ACCESS
                            | codes::SQL_UNREACHABLE
                            | codes::SQL_LOGIN_FAILED
                            | codes::SQL_DATABASE_NOT_FOUND
                    ) =>
                {
                    self.log.warn_ex(
                        Exception::from_agent_error(&e),
                        "No access to {Instance}",
                        &[Value::from(instance.server_name.as_str())],
                    );
                    denied = Some(Error::Agent(e));
                    continue;
                }
                Err(e) => return Err(e),
            };
            reachable = true;
            for db in order(&databases, preferred) {
                let tables = self.admin.list_tables(instance, db, ctx)?;
                if self.fingerprint.matches(&tables) {
                    return Ok((
                        instance.clone(),
                        db.to_owned(),
                        self.fingerprint.score(&tables),
                    ));
                }
                if eq_ignore_case(db, preferred)
                    && let Err(e) = self.fingerprint.require(&tables, db)
                {
                    mismatch = Some(e);
                }
            }
        }
        if let Some(m) = mismatch {
            return Err(m.into());
        }
        if let (false, Some(d)) = (reachable, denied) {
            return Err(d);
        }
        let list: Vec<&str> = instances.iter().map(|i| i.server_name.as_str()).collect();
        Err(AgentError::new(
            codes::SQL_DATABASE_NOT_FOUND,
            format!(
                "No on-premise POS database was found on the local SQL Server instance(s) ({}).",
                list.join(", ")
            ),
        )
        .into())
    }
}

/// User databases, the preferred one first (`Order`).
fn order<'a>(databases: &'a [String], preferred: &str) -> Vec<&'a str> {
    let user: Vec<&str> = databases
        .iter()
        .map(String::as_str)
        .filter(|d| !SYSTEM_DATABASES.iter().any(|s| eq_ignore_case(s, d)))
        .collect();
    let mut out: Vec<&str> = user
        .iter()
        .copied()
        .filter(|d| eq_ignore_case(d, preferred))
        .collect();
    out.extend(
        user.iter()
            .copied()
            .filter(|d| !eq_ignore_case(d, preferred)),
    );
    out
}

#[cfg(test)]
#[path = "bootstrapper_tests.rs"]
mod tests;
