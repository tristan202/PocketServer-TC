//! Icons and version info (the version is Cargo.toml's).
fn main() {
    println!("cargo:rerun-if-changed=res");
    winresource::WindowsResource::new()
        .set_icon_with_id("res/phone.ico", "1")
        .set_icon_with_id("res/add.ico", "2")
        .set("ProductName", "Pocket Server for Total Commander")
        .set("FileDescription", "Pocket Server for Total Commander")
        .set("OriginalFilename", "PocketServer.wfx64")
        .set("LegalCopyright", "GPL-3.0")
        .compile()
        .unwrap();
}
