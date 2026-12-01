//! The read-only Front Office verbs (RT-1558 S030/S032, RT-1610 S102, RT-1737 S117,
//! RT-1738 S121, ported from the PDAOrder agent): `fo.ar_search`, `fo.guest_picture`,
//! `fo.hotel_date`, `fo.meal_package` and `fo.meal_groups`. Like `fo.inhouse_search` each
//! answers from SELECTs only: no write transaction and no `Pda_SyncCommandLog` row, so a
//! redelivery simply reads again. An invalid payload is the `invalid_payload` rejection that
//! never reaches the source; a source refusal is a rejection with its reason; an error
//! (cancellation, SQL) propagates unchanged since the command wrote nothing. Without its
//! source a verb is an unknown type. The logs carry the RVC, counts and reasons only: never a
//! query, name, room, folio number or picture byte.

use std::sync::Arc;

use super::{SiteCommandExecutor, reasons};
use crate::commands::error::Result;
use crate::commands::fo_ar::FoArSource;
use crate::commands::fo_guest_picture::{self, FoPictureRead, FoPictureSource};
use crate::commands::fo_hotel_date::FoHotelDateSource;
use crate::commands::meal_check::FoMealSource;
use crate::commands::meal_groups::filter_groups;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    FoArSearchPayload, FoArSearchResult, FoGuestPicturePayload, FoHotelDatePayload,
    FoHotelDateResult, FoMealGroupsPayload, FoMealGroupsResult, FoMealPackagePayload,
    FoMealPackageResult, SyncCommand, SyncCommandResult, fo_guest_picture_reasons as why,
};
use crate::reporting::Value;
use crate::util::ctx::Ctx;

/// The sources of the read-only Front Office verbs.
#[derive(Default)]
pub(in crate::commands) struct FoReads {
    ar: Option<Arc<dyn FoArSource>>,
    picture: Option<Arc<dyn FoPictureSource>>,
    hotel_date: Option<Arc<dyn FoHotelDateSource>>,
    meal: Option<Arc<dyn FoMealSource>>,
}

impl SiteCommandExecutor {
    /// Runs `fo.ar_search` from `source` (without one the type is unknown).
    pub fn with_fo_ar(mut self, source: Arc<dyn FoArSource>) -> Self {
        self.fo_reads.ar = Some(source);
        self
    }

    /// Runs `fo.guest_picture` reading from `source` (without one the type is unknown).
    pub fn with_fo_picture(mut self, source: Arc<dyn FoPictureSource>) -> Self {
        self.fo_reads.picture = Some(source);
        self
    }

    /// Runs `fo.hotel_date` from `source` (without one the type is unknown).
    pub fn with_fo_hotel_date(mut self, source: Arc<dyn FoHotelDateSource>) -> Self {
        self.fo_reads.hotel_date = Some(source);
        self
    }

    /// Runs `fo.meal_package` and `fo.meal_groups` from `source` (RT-1737 S117, RT-1738 S121;
    /// without one the types are unknown).
    pub fn with_fo_meal(mut self, source: Arc<dyn FoMealSource>) -> Self {
        self.fo_reads.meal = Some(source);
        self
    }

    /// Runs `fo.ar_search`: Applied with a [`FoArSearchResult`], the `invalid_payload`
    /// rejection, or the source's refusal.
    pub(in crate::commands) fn fo_ar_search(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(source) = self.fo_reads.ar.clone() else {
            return Ok(self.reject(c, reasons::UNKNOWN_TYPE));
        };
        let p = match self.payload(c, "a fo.ar_search", FoArSearchPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let read = source.search(p.rvc, p.query.trim(), p.limit, ctx)?;
        if let Some(refusal) = read.refusal {
            self.log.warn(
                "fo.ar_search {Id}: rvc {Rvc} refused: {Reason}",
                &[
                    Value::from(c.command_id),
                    Value::from(p.rvc),
                    Value::from(refusal.as_str()),
                ],
            );
            return Ok(self.reject(c, &refusal));
        }
        self.log.info(
            "fo.ar_search {Id}: rvc {Rvc}: {Count} A/R account(s)",
            &[
                Value::from(c.command_id),
                Value::from(p.rvc),
                Value::from(read.accounts.len()),
            ],
        );
        let result = FoArSearchResult {
            rvc: p.rvc,
            accounts: read.accounts,
        };
        Ok(self.applied(c, Some(result.to_element())))
    }

    /// Runs `fo.guest_picture`: Applied with a [`FoGuestPictureResult`], the
    /// `invalid_payload` rejection, or the source's refusal.
    ///
    /// [`FoGuestPictureResult`]: crate::contracts::wire::FoGuestPictureResult
    pub(in crate::commands) fn fo_guest_picture(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(source) = self.fo_reads.picture.clone() else {
            return Ok(self.reject(c, reasons::UNKNOWN_TYPE));
        };
        let p = match self.payload(c, "a fo.guest_picture", FoGuestPicturePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let read = source.picture(p.rvc, p.room_no.trim(), p.folio_num, ctx)?;
        if let FoPictureRead::Refused(refusal) = &read {
            self.log.warn(
                "fo.guest_picture {Id}: rvc {Rvc} refused: {Reason}",
                &[
                    Value::from(c.command_id),
                    Value::from(p.rvc),
                    Value::from(refusal.as_str()),
                ],
            );
            return Ok(self.reject(c, refusal));
        }
        let result = fo_guest_picture::answer(p.rvc, p.folio_num, read);
        let outcome = result.reason.as_deref().unwrap_or("found");
        let args = [
            Value::from(c.command_id),
            Value::from(p.rvc),
            Value::from(outcome),
        ];
        let template = "fo.guest_picture {Id}: rvc {Rvc}: {Outcome}";
        if outcome == why::UNAVAILABLE {
            self.log.warn(template, &args);
        } else {
            self.log.info(template, &args);
        }
        Ok(self.applied(c, Some(result.to_element())))
    }

    /// Runs `fo.hotel_date`: Applied with a [`FoHotelDateResult`] or the `invalid_payload`
    /// rejection.
    pub(in crate::commands) fn fo_hotel_date(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(source) = self.fo_reads.hotel_date.clone() else {
            return Ok(self.reject(c, reasons::UNKNOWN_TYPE));
        };
        let p = match self.payload(c, "a fo.hotel_date", FoHotelDatePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let read = source.read(p.rvc, ctx)?;
        self.log.info(
            "fo.hotel_date {Id}: rvc {Rvc}: pos {Pos}, fo {Fo} ({Reason})",
            &[
                Value::from(c.command_id),
                Value::from(p.rvc),
                Value::from(read.pos_date.as_deref().unwrap_or("-")),
                Value::from(read.hotel_date.as_deref().unwrap_or("-")),
                Value::from(read.reason.as_deref().unwrap_or("ok")),
            ],
        );
        let result = FoHotelDateResult {
            rvc: p.rvc,
            pos_date: read.pos_date,
            hotel_date: read.hotel_date,
            reason: read.reason,
        };
        Ok(self.applied(c, Some(result.to_element())))
    }

    /// Runs `fo.meal_package`: Applied with a [`FoMealPackageResult`] or the `invalid_payload`
    /// rejection.
    pub(in crate::commands) fn fo_meal_package(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(source) = self.fo_reads.meal.clone() else {
            return Ok(self.reject(c, reasons::UNKNOWN_TYPE));
        };
        let p = match self.payload(c, "a fo.meal_package", FoMealPackagePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let read = source.meal_packages(p.rvc, p.room.trim(), &p.meal_date, ctx)?;
        // No guest data in the log: the RVC, the package count and the reason only.
        self.log.info(
            "fo.meal_package {Id}: rvc {Rvc}: {Count} package(s) ({Reason})",
            &[
                Value::from(c.command_id),
                Value::from(p.rvc),
                Value::from(read.packages.len() as i64),
                Value::from(read.reason.as_deref().unwrap_or("ok")),
            ],
        );
        let result = FoMealPackageResult {
            rvc: p.rvc,
            packages: read.packages,
            reason: read.reason,
        };
        Ok(self.applied(c, Some(result.to_element())))
    }

    /// Runs `fo.meal_groups`: Applied with a [`FoMealGroupsResult`] or the `invalid_payload`
    /// rejection.
    pub(in crate::commands) fn fo_meal_groups(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(source) = self.fo_reads.meal.clone() else {
            return Ok(self.reject(c, reasons::UNKNOWN_TYPE));
        };
        let p = match self.payload(c, "a fo.meal_groups", FoMealGroupsPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let code = p.group_code.as_deref().map(str::trim);
        let read = source.meal_groups(p.rvc, &p.meal_date, code, ctx)?;
        let (groups, packages) = match code {
            Some(_) => (read.groups, read.packages),
            None => (
                filter_groups(&read.groups, &p.query, FoMealGroupsPayload::MAX_GROUPS),
                Vec::new(),
            ),
        };
        // No group name or guest data in the log: the RVC, the counts and the reason only.
        self.log.info(
            "fo.meal_groups {Id}: rvc {Rvc}: {Groups} group(s), {Count} package(s) ({Reason})",
            &[
                Value::from(c.command_id),
                Value::from(p.rvc),
                Value::from(groups.len() as i64),
                Value::from(packages.len() as i64),
                Value::from(read.reason.as_deref().unwrap_or("ok")),
            ],
        );
        let result = FoMealGroupsResult {
            rvc: p.rvc,
            groups,
            packages,
            reason: read.reason,
        };
        Ok(self.applied(c, Some(result.to_element())))
    }
}
