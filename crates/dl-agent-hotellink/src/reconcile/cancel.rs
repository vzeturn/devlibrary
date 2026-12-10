//! `applyCancel` (Go `internal/agent/reconcile_cancel.go`), with the front-desk room splits of
//! the booking (RT-1754).

use std::collections::HashSet;

use super::{Reconciler, distinct, folios_to_pms};
use crate::error::{Error, Result};
use crate::gofmt::f0;
use crate::jobmodel::{Job, PmsResult};
use crate::log::{self, V};
use crate::pms::{FOLIO_LOG_CANCEL, Folio};

impl Reconciler {
    pub(super) fn apply_cancel(&self, job: &Job) -> Result<PmsResult> {
        let folios = self.find_existing_folios(job)?;
        let synced_at = self.now_utc_rfc3339();
        if folios.is_empty() {
            log::info(
                "cancel: không có folio để hủy",
                &[("bookingId", V::S(&job.booking_id))],
            );
            return Ok(PmsResult {
                action: "cancel".into(),
                completed: true,
                folios: Vec::new(),
                synced_at,
                ..PmsResult::default()
            });
        }
        if self.has_conflicting_folios(&folios, self.op_cancel())? {
            return Ok(PmsResult {
                action: "cancel".into(),
                completed: false,
                needs_manual: true,
                reason: format!(
                    "booking {}: folio đang xung đột (đã nhận phòng/đổi trạng thái), không hủy tự động",
                    job.booking_id
                ),
                folios: folios_to_pms(&folios),
                synced_at,
                ..PmsResult::default()
            });
        }
        let splits = self.cancellable_room_splits(job, &folios)?;
        let mut snapshot: Vec<Folio> = folios.iter().chain(&splits).cloned().collect();
        self.cancel_with_splits_logged(job, &folios, &splits)?;
        for f in &mut snapshot {
            if f.cancel_num == 0.0 {
                f.cancel_num = f.folio_num;
            }
        }
        log::info(
            "đã hủy folio",
            &[
                ("bookingId", V::S(&job.booking_id)),
                ("count", V::I(snapshot.len() as i64)),
                ("roomSplits", V::I(splits.len() as i64)),
            ],
        );
        Ok(PmsResult {
            action: "cancel".into(),
            completed: true,
            folios: folios_to_pms(&snapshot),
            synced_at,
            ..PmsResult::default()
        })
    }

    /// `cancellableRoomSplits` (RT-1754). The front desk splits an HL stay into more rooms by
    /// copying the folio inside the same ConfirmNum (RT-1126): the copy keeps Booker (the OTA ref)
    /// but has no ExternalConfirmNumber, so `find_existing_folios` (which stops at the keyed
    /// folios) never sees it and an HL cancel left the copy live. A live folio carrying the
    /// booking's Booker in the ConfirmNum of a keyed folio being cancelled belongs to the same
    /// reservation and is cancelled with it. A split the cancel policy protects (checked in, room
    /// lock) is left alone and the hub audit keeps flagging it. A lookup error fails the job
    /// (retry) rather than cancelling half the stay.
    fn cancellable_room_splits(&self, job: &Job, keyed: &[Folio]) -> Result<Vec<Folio>> {
        let confirms: Vec<f64> = keyed
            .iter()
            .map(|f| f.confirm_num)
            .filter(|c| *c > 0.0)
            .collect();
        if confirms.is_empty() {
            return Ok(Vec::new());
        }
        let mut taken: HashSet<i32> = keyed.iter().map(|f| f.id).collect();
        let mut out = Vec::new();
        for key in distinct(&[&job.booker, &job.booking_id]) {
            let by_booker = self.repo.get_folios_by_booker(key).map_err(|e| {
                Error::other(format!(
                    "booking {}: room-split lookup: {e}",
                    job.booking_id
                ))
            })?;
            for f in by_booker {
                if taken.contains(&f.id) || !confirms.contains(&f.confirm_num) {
                    continue;
                }
                taken.insert(f.id);
                if self.has_conflicting_folios(std::slice::from_ref(&f), self.op_cancel())? {
                    log::warn(
                        "cancel: folio tách phòng bị policy chặn, giữ nguyên (cần xử lý tay)",
                        &[
                            ("bookingId", V::S(&job.booking_id)),
                            ("folioNum", V::S(&f0(f.folio_num))),
                        ],
                    );
                    continue;
                }
                out.push(f);
            }
        }
        Ok(out)
    }

    /// Keyed folios and their room splits in ONE transaction, then one `HL:Cancel` FolioLog row
    /// per folio; a split's row names the keyed folio(s) of its confirmation.
    fn cancel_with_splits_logged(
        &self,
        job: &Job,
        keyed: &[Folio],
        splits: &[Folio],
    ) -> Result<()> {
        if splits.is_empty() {
            return self.cancel_folios_logged(job, keyed, "HL cancel");
        }
        let all: Vec<Folio> = keyed.iter().chain(splits).cloned().collect();
        self.repo.cancel_folios(&all)?;
        for f in keyed {
            self.log_folio_any(
                f.folio_num,
                FOLIO_LOG_CANCEL,
                "live",
                &format!(
                    "cancelled: HL cancel (hl={} ext={})",
                    job.booking_id, job.booker
                ),
            );
        }
        for f in splits {
            let of: Vec<String> = keyed
                .iter()
                .filter(|k| k.confirm_num == f.confirm_num)
                .map(|k| f0(k.folio_num))
                .collect();
            self.log_folio_any(
                f.folio_num,
                FOLIO_LOG_CANCEL,
                "live",
                &format!(
                    "cancelled: HL cancel, front-desk room split of folio {} (hl={} ext={})",
                    of.join(","),
                    job.booking_id,
                    job.booker
                ),
            );
        }
        Ok(())
    }
}
