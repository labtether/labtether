//! Gives the Windows program its icon. GPUI looks for the icon with the number 1 and uses it for
//! the window and the taskbar; Explorer and the Start menu show it, too.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=windows");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|system| system == "windows") {
        embed_resource::compile("windows/labtether.rc", embed_resource::NONE)
            .manifest_required()
            .expect("the icon of the Windows program");
    }
}
