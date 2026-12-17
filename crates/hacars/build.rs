//! On Windows, puts the icon and the name the Explorer and Task Manager show into hacars.exe.
//! Elsewhere it does nothing.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    windows();
}

#[cfg(windows)]
fn windows() {
    const ICON: &str = "../../packaging/windows/hacars.ico";
    println!("cargo::rerun-if-changed={ICON}");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ICON).set("FileDescription", "HaCARs").set("ProductName", "HaCARs");
    if let Err(e) = res.compile() {
        // A release must have it. While developing, a missing Windows SDK is no reason to stop.
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            panic!("couldn't put the icon into the program: {e}");
        }
        println!("cargo::warning=no icon in the program: {e}");
    }
}

#[cfg(not(windows))]
fn windows() {}
