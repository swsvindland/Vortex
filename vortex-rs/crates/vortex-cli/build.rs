//! Windows: the icon and the version resource of `vortex-cli.exe` (as for
//! `vortex-rs.exe`, see `vortex-app/build.rs`).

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
        .set("FileDescription", "Vortex RS command line")
        .set("InternalName", "vortex-cli")
        .set("OriginalFilename", "vortex-cli.exe")
        .set("CompanyName", "Vortex RS contributors")
        .set("LegalCopyright", "GPL-3.0. A port of Vortex; not affiliated with Nexus Mods.")
        .set("Comments", "https://github.com/swsvindland/Vortex");
    if let Err(e) = res.compile() {
        if std::env::var("VORTEX_RS_REQUIRE_RESOURCES").is_ok_and(|v| v == "1") {
            panic!("could not compile the Windows resources (icon, version): {e}");
        }
        println!("cargo:warning=vortex-cli.exe built without its icon and version resource: {e}");
    }
}
