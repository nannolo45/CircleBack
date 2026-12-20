//! Embeds the app icon in the Windows .exe so Explorer, the taskbar and
//! Alt+Tab show it. Works for MSVC and for the mingw cross build.
//! For the cross build it also compiles a piece of UnRAR (see below).
fn main() {
    println!("cargo:rerun-if-changed=assets/icon/circleback.rc");
    println!("cargo:rerun-if-changed=assets/icon/circleback.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/icon/circleback.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
        // unrar_sys decides by the host whether to build its Windows parts:
        // supply them when cross-building from another system.
        if !cfg!(windows) {
            println!("cargo:rerun-if-changed=packaging/windows/unrar-isnt.cpp");
            // As an object, not a library: the linker would look in a
            // library before UnRAR's and drop what UnRAR needs from it.
            for obj in cc::Build::new().cpp(true).file("packaging/windows/unrar-isnt.cpp").compile_intermediates() {
                println!("cargo:rustc-link-arg-bins={}", obj.display());
            }
            println!("cargo:rustc-link-arg-bins=-lkernel32");
            println!("cargo:rustc-link-lib=powrprof");
        }
    }
}
