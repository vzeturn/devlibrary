//! A launcher exe is not a payload (RT-3075): the store updater refuses the migration release.

use dl_agent_launcher::mark::{LAUNCHER_MARK, is_launcher_exe};

#[test]
fn both_sides_agree_on_the_mark() {
    assert_eq!(
        LAUNCHER_MARK.as_slice(),
        dl_agent::launcher_env::launcher_mark()
    );
    let mut exe = b"MZ".to_vec();
    exe.extend_from_slice(&LAUNCHER_MARK);
    assert!(is_launcher_exe(&exe) && dl_agent::launcher_env::is_launcher_exe(&exe));
    assert!(
        !is_launcher_exe(b"MZ payload") && !dl_agent::launcher_env::is_launcher_exe(b"MZ payload")
    );
}
