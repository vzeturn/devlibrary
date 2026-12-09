//! Compiles the vendored SQLite amalgamation (feature `bundled`) with the C compiler of the
//! target and links it statically. Without the feature nothing is built: the crate then loads
//! the operating system's library at run time.
//!
//! Compiler: `CC_<target>` / `CC` if set, else `<arch>-w64-mingw32-gcc` for a Windows GNU
//! target, else `cc`. Archiver: `AR_<target>` / `AR`, else the compiler name with `gcc`
//! replaced by `ar`, else `ar`.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn var(name: &str) -> Option<String> {
    println!("cargo:rerun-if-env-changed={name}");
    env::var(name).ok().filter(|v| !v.is_empty())
}

fn tool(kind: &str, target: &str) -> String {
    let key = target.replace('-', "_");
    var(&format!("{kind}_{key}"))
        .or_else(|| var(kind))
        .unwrap_or_default()
}

fn run(cmd: &mut Command) {
    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("cannot run {cmd:?}: {e}"));
    assert!(status.success(), "{cmd:?} failed: {status}");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_BUNDLED").is_none() {
        return;
    }
    println!("cargo:rerun-if-changed=vendor/sqlite3.c");
    println!("cargo:rerun-if-changed=vendor/sqlite3.h");
    let target = env::var("TARGET").expect("TARGET");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let windows_gnu = target.contains("windows-gnu");

    let mut cc = tool("CC", &target);
    if cc.is_empty() {
        cc = if windows_gnu {
            let arch = if target.starts_with("i686") {
                "i686"
            } else {
                "x86_64"
            };
            format!("{arch}-w64-mingw32-gcc")
        } else {
            "cc".to_owned()
        };
    }
    let mut ar = tool("AR", &target);
    if ar.is_empty() {
        ar = if cc.ends_with("gcc") {
            format!("{}ar", &cc[..cc.len() - 3])
        } else {
            "ar".to_owned()
        };
    }

    let obj = out.join("sqlite3.o");
    let mut c = Command::new(&cc);
    c.arg("-c")
        .arg("-O2")
        .arg("-w")
        .arg("-ffunction-sections")
        .arg("-fdata-sections")
        .arg(manifest.join("vendor/sqlite3.c"))
        .arg("-I")
        .arg(manifest.join("vendor"))
        .arg("-o")
        .arg(&obj)
        // What dl-sqlite needs: multi-thread safe connections (NOMUTEX use), JSON and UPSERT
        // come with the 3.35+ amalgamation. No run-time extension loading, no memory counters.
        .arg("-DSQLITE_THREADSAFE=1")
        .arg("-DSQLITE_OMIT_LOAD_EXTENSION")
        .arg("-DSQLITE_DEFAULT_MEMSTATUS=0")
        .arg("-DSQLITE_ENABLE_MATH_FUNCTIONS");
    if windows_gnu {
        // Windows 7 is the floor: do not let a newer mingw header set bind to Windows 8+ APIs.
        c.arg("-D_WIN32_WINNT=0x0601").arg("-DWINVER=0x0601");
    } else {
        c.arg("-fPIC");
    }
    run(&mut c);

    let lib = out.join("libsqlite3.a");
    let _ = std::fs::remove_file(&lib);
    run(Command::new(&ar).arg("crs").arg(&lib).arg(&obj));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=sqlite3");
}
