//! Embeds the app icon in the Windows .exe so Explorer, the taskbar and
//! Alt+Tab show it. Works for MSVC and for the mingw cross build.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon/circleback.rc");
    println!("cargo:rerun-if-changed=assets/icon/circleback.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/icon/circleback.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
