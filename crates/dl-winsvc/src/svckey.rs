//! The service's registry key (RT-3073). The SCM keeps a service in memory after its key under
//! `HKLM\SYSTEM\CurrentControlSet\Services\<name>` was deleted behind its back (an
//! antivirus clean-up or a registry cleaner); every `ChangeServiceConfigW` on it then fails with
//! `ERROR_FILE_NOT_FOUND` because the change cannot be persisted. Recreating the key with the
//! values `CreateServiceW` writes lets the change go through and survive a reboot.

use crate::Error;
use crate::raw::SERVICE_WIN32_OWN_PROCESS;
use crate::scm::ServiceConfig;

/// `SERVICE_ERROR_NORMAL`, as [`Manager::create`](crate::scm::Manager::create) registers it.
const ERROR_NORMAL: u32 = 1;

/// One registry value of the service key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyValue {
    /// `REG_DWORD`.
    Dword(u32),
    /// `REG_SZ`.
    Sz(String),
    /// `REG_EXPAND_SZ`.
    ExpandSz(String),
}

/// The key path below `HKEY_LOCAL_MACHINE`; a name that would leave the Services key fails.
pub(crate) fn key_path(name: &str) -> Result<String, Error> {
    if name.is_empty() || name.contains(['\\', '/']) {
        return Err(Error::InvalidInput("service name for its registry key"));
    }
    Ok(format!(r"SYSTEM\CurrentControlSet\Services\{name}"))
}

/// The values an own-process service created by [`Manager::create`](crate::scm::Manager::create)
/// has: type, start, error control, command line, display name and the LocalSystem account.
pub(crate) fn key_values(config: &ServiceConfig, start: u32) -> Vec<(&'static str, KeyValue)> {
    let account = if config.service_start_name.is_empty() {
        "LocalSystem".to_owned()
    } else {
        config.service_start_name.clone()
    };
    vec![
        ("Type", KeyValue::Dword(SERVICE_WIN32_OWN_PROCESS)),
        ("Start", KeyValue::Dword(start)),
        ("ErrorControl", KeyValue::Dword(ERROR_NORMAL)),
        (
            "ImagePath",
            KeyValue::ExpandSz(config.binary_path_name.clone()),
        ),
        ("DisplayName", KeyValue::Sz(config.display_name.clone())),
        ("ObjectName", KeyValue::Sz(account)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scm::StartType;

    #[test]
    fn the_key_holds_what_create_service_registers() {
        let cfg = ServiceConfig::new(
            "DevLibrary Agent",
            StartType::Automatic,
            r#""C:\Program Files\DevLibrary\dl-agent\dl-agent.exe" run --data C:\ProgramData\dl-agent"#,
        );
        let v = key_values(&cfg, 2);
        assert_eq!(v[0], ("Type", KeyValue::Dword(0x10)));
        assert_eq!(v[1], ("Start", KeyValue::Dword(2)));
        assert_eq!(v[2], ("ErrorControl", KeyValue::Dword(1)));
        assert_eq!(
            v[3],
            (
                "ImagePath",
                KeyValue::ExpandSz(cfg.binary_path_name.clone())
            )
        );
        assert_eq!(
            v[4],
            ("DisplayName", KeyValue::Sz("DevLibrary Agent".into()))
        );
        assert_eq!(v[5], ("ObjectName", KeyValue::Sz("LocalSystem".into())));
    }

    #[test]
    fn the_key_path_stays_below_services() {
        assert_eq!(
            key_path("dl-agent").unwrap(),
            r"SYSTEM\CurrentControlSet\Services\dl-agent"
        );
        assert!(key_path(r"..\Run").is_err());
        assert!(key_path("a/b").is_err());
        assert!(key_path("").is_err());
    }
}
