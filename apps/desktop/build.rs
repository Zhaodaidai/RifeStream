use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/rife.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let rc = out.join("icon.rc");
    let icon = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("assets/rife.ico");
    std::fs::write(&rc, format!("1 ICON \"{}\"\n", icon.display().to_string().replace('\\', "/"))).unwrap();
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let resource = out.join(if msvc { "icon.res" } else { "icon.o" });
    let status = if msvc {
        Command::new("rc.exe").args(["/nologo", "/fo"]).arg(&resource).arg(&rc).status()
    } else {
        Command::new("windres").args(["-O", "coff", "-i"]).arg(&rc).arg("-o").arg(&resource).status()
    };
    assert!(status.expect("Windows resource compiler (rc.exe or windres) required").success());
    println!("cargo:rustc-link-arg-bin=rife={}", resource.display());
}