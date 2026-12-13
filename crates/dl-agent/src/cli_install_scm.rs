//! Service-manager failures of the Windows machine setup (RT-3073): a service whose registry key
//! was removed behind the SCM's back is repaired, and every failure gets the hint that matches its
//! Win32 code. The antivirus trust hint is printed only when the failure looks like a block.

use std::path::Path;

use dl_winsvc::{Error, codes};

/// Runs `update` (the service's `ChangeServiceConfigW`); when it fails with
/// `ERROR_FILE_NOT_FOUND` (the SCM still holds the service but its registry key is gone, so the
/// change cannot be saved) recreates the key with `restore` and runs `update` once more. A key
/// that exists, or one that cannot be recreated, leaves the first error.
pub(crate) fn update_restoring_key(
    mut update: impl FnMut() -> Result<(), Error>,
    restore: impl FnOnce() -> Result<bool, Error>,
) -> Result<(), Error> {
    let first = match update() {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    if first.code() != Some(codes::FILE_NOT_FOUND) {
        return Err(first);
    }
    match restore() {
        Ok(true) => {
            println!(
                "The service's registry key was missing (removed outside the installer); recreated it"
            );
            update()
        }
        Ok(false) => Err(first),
        Err(e) => {
            eprintln!("Warning: the service's registry key could not be recreated: {e}");
            Err(first)
        }
    }
}

/// True when a service-manager failure is what an antivirus block leaves behind: a missing file
/// or key, access denied to an Administrator, or the antivirus's own codes.
pub(crate) fn av_consistent(e: &Error) -> bool {
    matches!(
        e.code(),
        Some(
            codes::FILE_NOT_FOUND
                | codes::PATH_NOT_FOUND
                | codes::ACCESS_DENIED
                | codes::VIRUS_INFECTED
                | codes::VIRUS_DELETED
        )
    )
}

/// The "Next:" line for a service-manager failure on `service` (program `exe`).
pub(crate) fn service_next(e: &Error, service: &str, exe: &Path) -> String {
    let start = e.operation() == Some("StartServiceW");
    match e.code() {
        Some(codes::SERVICE_MARKED_FOR_DELETE) => "close the Services console and run again".into(),
        Some(codes::FILE_NOT_FOUND | codes::PATH_NOT_FOUND) if start => format!(
            "{} is missing (antivirus quarantine?): restore it or allow it in the antivirus, then run the installer again",
            exe.display()
        ),
        Some(codes::FILE_NOT_FOUND | codes::PATH_NOT_FOUND) => format!(
            "the registry key HKLM\\SYSTEM\\CurrentControlSet\\Services\\{service} is missing and could not be recreated: restart Windows, then run the installer again"
        ),
        Some(codes::VIRUS_INFECTED | codes::VIRUS_DELETED) => format!(
            "the antivirus blocked {}: allow it (see above), then run the installer again",
            exe.display()
        ),
        Some(codes::ACCESS_DENIED) => {
            "run PowerShell as Administrator; if it repeats, the antivirus blocks service changes (see above)".into()
        }
        _ => "run again; if it repeats, restart Windows".into(),
    }
}

/// The antivirus trust lines for a failure: none unless it looks like a block (`blocked`) and
/// another antivirus is in charge. The first line of [`crate::av::trust_hint`] (which antivirus) was
/// already printed at the start.
pub(crate) fn av_block_hint(
    blocked: bool,
    others: &[String],
    exe: &Path,
    dir: &Path,
    sha: Option<&str>,
) -> Vec<String> {
    if !blocked {
        return Vec::new();
    }
    crate::av::trust_hint(others, exe, dir, sha)
        .into_iter()
        .skip(1)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn win32(op: &'static str, code: u32) -> Error {
        Error::Win32 { op, code }
    }

    /// The customer's failure: ChangeServiceConfigW on the enrolled service returned error 2.
    fn key_gone() -> Error {
        win32("ChangeServiceConfigW", codes::FILE_NOT_FOUND)
    }

    #[test]
    fn a_missing_service_key_is_recreated_and_the_change_retried() {
        let (updates, restores) = (Cell::new(0), Cell::new(0));
        let r = update_restoring_key(
            || {
                updates.set(updates.get() + 1);
                if restores.get() == 0 {
                    Err(key_gone())
                } else {
                    Ok(())
                }
            },
            || {
                restores.set(restores.get() + 1);
                Ok(true)
            },
        );
        assert!(r.is_ok());
        assert_eq!((updates.get(), restores.get()), (2, 1));
    }

    #[test]
    fn an_existing_or_unwritable_key_keeps_the_first_error() {
        for restore in [
            Ok(false),
            Err(win32("RegCreateKeyExW", codes::ACCESS_DENIED)),
        ] {
            let updates = Cell::new(0);
            let r = update_restoring_key(
                || {
                    updates.set(updates.get() + 1);
                    Err(key_gone())
                },
                || restore.clone(),
            );
            assert_eq!(r.unwrap_err().code(), Some(codes::FILE_NOT_FOUND));
            assert_eq!(updates.get(), 1);
        }
    }

    #[test]
    fn other_errors_do_not_touch_the_registry() {
        let r = update_restoring_key(
            || Err(win32("ChangeServiceConfigW", codes::ACCESS_DENIED)),
            || panic!("restore must not run"),
        );
        assert_eq!(r.unwrap_err().code(), Some(codes::ACCESS_DENIED));
    }

    #[test]
    fn only_a_pending_delete_says_close_the_services_console() {
        let exe = Path::new(r"C:\Program Files\DevLibrary\dl-agent\dl-agent.exe");
        let marked = win32("ChangeServiceConfigW", codes::SERVICE_MARKED_FOR_DELETE);
        assert!(service_next(&marked, "dl-agent", exe).contains("close the Services console"));
        for e in [
            key_gone(),
            win32("StartServiceW", codes::FILE_NOT_FOUND),
            win32("ChangeServiceConfigW", codes::ACCESS_DENIED),
            win32("CreateServiceW", codes::VIRUS_DELETED),
            win32("ChangeServiceConfigW", 1234),
        ] {
            let next = service_next(&e, "dl-agent", exe);
            assert!(!next.contains("Services console"), "{e}: {next}");
        }
    }

    #[test]
    fn error_2_names_the_missing_key_or_the_missing_program() {
        let exe = Path::new(r"C:\Program Files\DevLibrary\dl-agent\dl-agent.exe");
        let key = service_next(&key_gone(), "dl-agent", exe);
        assert!(
            key.contains(r"HKLM\SYSTEM\CurrentControlSet\Services\dl-agent"),
            "{key}"
        );
        assert!(key.contains("restart Windows"), "{key}");
        let start = service_next(
            &win32("StartServiceW", codes::FILE_NOT_FOUND),
            "dl-agent",
            exe,
        );
        assert!(start.contains(r"dl-agent.exe is missing"), "{start}");
    }

    #[test]
    fn the_kaspersky_hint_comes_only_with_a_block_like_failure() {
        let others = vec!["Kaspersky".to_string()];
        let (exe, dir) = (Path::new(r"C:\p\dl-agent.exe"), Path::new(r"C:\d"));
        let hint = |e: &Error| av_block_hint(av_consistent(e), &others, exe, dir, None).join("\n");
        for e in [
            key_gone(),
            win32("StartServiceW", codes::FILE_NOT_FOUND),
            win32("ChangeServiceConfigW", codes::ACCESS_DENIED),
            win32("CreateServiceW", codes::VIRUS_INFECTED),
        ] {
            let h = hint(&e);
            assert!(
                h.contains("Do not monitor application activity"),
                "{e}: {h}"
            );
            assert!(h.contains("Trusted application"), "{e}: {h}");
        }
        for e in [
            win32("ChangeServiceConfigW", codes::SERVICE_MARKED_FOR_DELETE),
            win32("StartServiceW", 1053),
        ] {
            assert!(hint(&e).is_empty(), "{e}");
        }
        assert!(av_block_hint(true, &[], exe, dir, None).is_empty());
    }
}
