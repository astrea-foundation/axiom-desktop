//! Name this program and its publisher in Windows prompts, Task Manager and file properties.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../desktop/build/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../desktop/build/icon.ico")
            .set("ProductName", "AstreaAI")
            .set("FileDescription", "AstreaAI Proxy")
            .set("CompanyName", "Astrea Labs, Inc.")
            .compile()
            .expect("Compile Windows version information");
    }
}
