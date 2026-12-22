fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    // The Windows resource compiler exists only there; cross builds go without.
    if cfg!(windows) && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new().set_icon("packaging/icon.ico").set("ProductName", "Tamriel")
            .set("FileDescription", "Tamriel").compile().expect("resources");
    }
}
