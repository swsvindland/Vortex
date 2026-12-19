//! Windows: the icon and the version resource of `vortex-rs.exe` (Explorer's
//! Properties → Details, Task Manager's name, the taskbar). GPUI loads icon
//! resource 1 for the window, so the title bar shows it too. The version is
//! the workspace version in `Cargo.toml`.
//!
//! Without the Windows SDK's `rc.exe` the build goes on without them and warns;
//! `VORTEX_RS_REQUIRE_RESOURCES=1` (release builds, CI) makes that an error.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/vortex-rs.ico");
    println!("cargo:rerun-if-env-changed=VORTEX_RS_REQUIRE_RESOURCES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = dir.join("../../assets/vortex-rs.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(&icon.to_string_lossy())
        .set("ProductName", "Vortex RS")
        .set("FileDescription", "Vortex RS")
        .set("InternalName", "vortex-rs")
        .set("OriginalFilename", "vortex-rs.exe")
        .set("CompanyName", "Vortex RS contributors")
        .set("LegalCopyright", "GPL-3.0. A port of Vortex; not affiliated with Nexus Mods.")
        .set("Comments", "https://github.com/swsvindland/Vortex");
    if let Err(e) = res.compile() {
        if std::env::var("VORTEX_RS_REQUIRE_RESOURCES").is_ok_and(|v| v == "1") {
            panic!("could not compile the Windows resources (icon, version): {e}");
        }
        println!("cargo:warning=vortex-rs.exe built without its icon and version resource: {e}");
    }
}
