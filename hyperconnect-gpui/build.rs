//! Build-time fallback for distributions that ship `libxkbcommon-x11.so.0`
//! without the `-dev` symlink `libxkbcommon-x11.so`.
//!
//! GPUI's X11 backend links `-lxkbcommon-x11`. Installing
//! `libxkbcommon-x11-dev` is the preferred fix; this fallback keeps `cargo
//! build` working on minimal desktops that only have the runtime library.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if cfg!(not(target_os = "linux")) {
        return;
    }

    let candidates = [
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
    ];
    let mut versioned = None;
    for dir in candidates {
        let dir = Path::new(dir);
        if dir.join("libxkbcommon-x11.so").exists() {
            return;
        }
        if versioned.is_none() && dir.join("libxkbcommon-x11.so.0").exists() {
            versioned = Some(dir.to_owned());
        }
    }
    let Some(libdir) = versioned else {
        return;
    };
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let link = out_dir.join("libxkbcommon-x11.so");
    let target = libdir.join("libxkbcommon-x11.so.0");
    let _ = fs::remove_file(&link);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let _ = symlink(target, &link);
    }
    println!("cargo:rustc-link-search=native={}", out_dir.display());
}
