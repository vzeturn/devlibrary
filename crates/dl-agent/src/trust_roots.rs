//! Root certificates the clouds chain to, added to the machine store on old Windows (RT-2454).
//!
//! `arrival.pms.id.vn` serves a Let's Encrypt chain that ends at ISRG Root X2 (cross-signed by
//! ISRG Root X1). Windows 7 / Server 2008 R2 (NT 6.1) boxes without automatic root updates lack
//! both, so SChannel reports "TLS certificate is not trusted". The service adds the two bundled
//! roots to `LocalMachine\ROOT` when they are absent: once per start, after the boot is counted,
//! on its own thread, idempotent, pinned by SHA-256, NT < 6.2 only.

use std::io;

use dl_hash::{Digest, Sha256};

/// One bundled root certificate.
pub struct Root {
    /// Display name for the log line.
    pub name: &'static str,
    /// SHA-256 of the DER bytes, lowercase hex (the certificate's SHA-256 fingerprint).
    pub sha256: &'static str,
    /// DER bytes.
    pub der: &'static [u8],
}

/// The roots the pms.id.vn clouds chain to and NT 6.1 lacks.
pub const ROOTS: [Root; 2] = [
    Root {
        name: "ISRG Root X1",
        sha256: "96bcec06264976f37460779acf28c5a7cfe8a3c0aae11a8ffcee05c0bddf08c6",
        der: include_bytes!("../roots/isrg-root-x1.der"),
    },
    Root {
        name: "ISRG Root X2",
        sha256: "69729b8e15a86efc177a57afb7171dfc64add28c2fca8cf1507e34453ccb1470",
        der: include_bytes!("../roots/isrg-root-x2.der"),
    },
];

/// Whether a host at this NT version needs the roots: NT before 6.2 (Windows 8 / Server 2012),
/// whose root list predates ISRG.
pub fn needed(nt: (u32, u32, u32)) -> bool {
    (nt.0, nt.1) < (6, 2)
}

/// Checks each root against its pin; the name of the first one that does not match.
fn check_pins(roots: &[Root]) -> Result<(), &'static str> {
    match roots
        .iter()
        .find(|r| hex(Sha256::digest(r.der)) != r.sha256)
    {
        Some(r) => Err(r.name),
        None => Ok(()),
    }
}

fn hex(d: impl AsRef<[u8]>) -> String {
    dl_encoding::hex::encode(d)
}

/// Adds `roots` through `add` when the host at `nt` needs them. `None`: nothing to do (NT
/// 6.2 or later, or the version is unknown); otherwise the one log line, `Err` for a warning.
pub fn ensure_with(
    nt: Option<(u32, u32, u32)>,
    roots: &[Root],
    add: impl FnOnce(&[&[u8]]) -> io::Result<Vec<bool>>,
) -> Option<Result<String, String>> {
    if !nt.is_some_and(needed) {
        return None;
    }
    if let Err(name) = check_pins(roots) {
        return Some(Err(format!(
            "{name} does not match its pinned SHA-256; not added"
        )));
    }
    let ders: Vec<&[u8]> = roots.iter().map(|r| r.der).collect();
    Some(match add(&ders) {
        Ok(added) => {
            let parts: Vec<String> = roots
                .iter()
                .zip(added)
                .map(|(r, new)| {
                    format!("{} {}", r.name, if new { "added" } else { "already there" })
                })
                .collect();
            Ok(format!(
                "root certificates for the clouds: {}",
                parts.join(", ")
            ))
        }
        Err(e) => Err(format!(
            "cannot add the root certificates for the clouds: {e}"
        )),
    })
}

/// Runs [`ensure`] on its own thread. The agent calls it once the boot is counted
/// ([`crate::update::on_boot`]): a crash in it still rolls an update back, and a hang cannot
/// hold up the agent (RT-2454: called before the boot count, 1.4.34 left a box with no
/// heartbeat and no rollback).
#[cfg(windows)]
pub fn spawn() {
    if let Err(e) = std::thread::Builder::new()
        .name("trust-roots".into())
        .spawn(ensure)
    {
        dl_log::warn!("cannot start the root certificate check"; error = %e);
    }
}

/// Adds the bundled roots to the machine store on NT < 6.2 and logs one line.
#[cfg(windows)]
pub fn ensure() {
    let nt = crate::host::os_version()
        .as_deref()
        .and_then(crate::host::nt_version);
    match ensure_with(nt, &ROOTS, dl_tls::trust_machine_roots) {
        None => {}
        Some(Ok(line)) => dl_log::info!("{line}"),
        Some(Err(line)) => dl_log::warn!("{line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_roots_match_their_pins() {
        assert_eq!(check_pins(&ROOTS), Ok(()));
        assert_eq!(ROOTS[0].der.len(), 1391);
        assert_eq!(ROOTS[1].der.len(), 543);
    }

    #[test]
    fn needed_only_before_nt_6_2() {
        assert!(needed((6, 1, 7600)));
        assert!(needed((6, 1, 7601)));
        assert!(needed((6, 0, 6002)));
        assert!(!needed((6, 2, 9200)));
        assert!(!needed((6, 3, 9600)));
        assert!(!needed((10, 0, 14393)));
    }

    #[test]
    fn skips_new_or_unknown_windows_without_touching_the_store() {
        let never = |_: &[&[u8]]| -> io::Result<Vec<bool>> { panic!("store touched") };
        assert_eq!(ensure_with(Some((10, 0, 17763)), &ROOTS, never), None);
        assert_eq!(ensure_with(None, &ROOTS, never), None);
    }

    #[test]
    fn reports_added_and_present_roots_in_one_line() {
        let mut seen = 0;
        let out = ensure_with(Some((6, 1, 7600)), &ROOTS, |ders| {
            seen = ders.len();
            assert_eq!(ders[0], ROOTS[0].der);
            Ok(vec![true, false])
        });
        assert_eq!(seen, 2);
        assert_eq!(
            out,
            Some(Ok(
                "root certificates for the clouds: ISRG Root X1 added, ISRG Root X2 already there"
                    .into()
            ))
        );
    }

    #[test]
    fn store_failure_is_a_warning() {
        let out = ensure_with(Some((6, 1, 7601)), &ROOTS, |_| {
            Err(io::Error::other("access denied"))
        });
        assert_eq!(
            out,
            Some(Err(
                "cannot add the root certificates for the clouds: access denied".into()
            ))
        );
    }

    #[test]
    fn refuses_a_root_that_does_not_match_its_pin() {
        let bad = [Root {
            name: "Fake",
            sha256: ROOTS[0].sha256,
            der: ROOTS[1].der,
        }];
        let never = |_: &[&[u8]]| -> io::Result<Vec<bool>> { panic!("store touched") };
        assert_eq!(
            ensure_with(Some((6, 1, 7600)), &bad, never),
            Some(Err(
                "Fake does not match its pinned SHA-256; not added".into()
            ))
        );
    }
}
