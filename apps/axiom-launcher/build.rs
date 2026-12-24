//! Make the launcher self-contained, and name its publisher in Windows.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../desktop/build/icon.ico");
    let target = |name: &str| std::env::var(format!("CARGO_CFG_TARGET_{name}")).unwrap_or_default();
    if target("OS") != "windows" {
        return;
    }
    if target("ENV") == "msvc" {
        // The CLI's C runtime DLLs are installed beside it in bin, not on PATH
        // beside this program. Link that small runtime in, and keep using the
        // universal C runtime that is part of Windows.
        for argument in [
            "/NODEFAULTLIB:msvcrt.lib",
            "/NODEFAULTLIB:vcruntime.lib",
            "/NODEFAULTLIB:libucrt.lib",
            "/DEFAULTLIB:libcmt.lib",
            "/DEFAULTLIB:libvcruntime.lib",
            "/DEFAULTLIB:ucrt.lib",
        ] {
            println!("cargo:rustc-link-arg-bins={argument}");
        }
    }
    winresource::WindowsResource::new()
        .set_icon("../desktop/build/icon.ico")
        .set("ProductName", "AstreaAI")
        .set("FileDescription", "AstreaAI CLI")
        .set("CompanyName", "Astrea Labs, Inc.")
        .compile()
        .expect("Compile Windows version information");
}
