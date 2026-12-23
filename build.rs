//! Windows: put the app icon and version details into both .exe files
//! (what Explorer, the taskbar pin and the installer show).

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico")
        .set("ProductName", "OBS Next")
        .set("FileDescription", "OBS Next")
        .set("CompanyName", "OBS Next")
        .set("LegalCopyright", "GPL-2.0-or-later");
    // A missing resource compiler only costs the icon, never the build.
    if let Err(e) = res.compile() {
        println!("cargo:warning=no exe icon ({e})");
    }
}
