fn main() {
    // macOS 10.15 support: objc2-app-kit (via tauri/muda/rfd) links the
    // UniformTypeIdentifiers framework, which only exists on macOS 11+.
    // Weak-link it so the app still launches on Catalina (the API is not used there).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,UniformTypeIdentifiers");
    }
    tauri_build::build()
}
