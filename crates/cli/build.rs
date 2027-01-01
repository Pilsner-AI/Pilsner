fn main() {
    // Tokio's worker stack size does not cover the thread polling block_on.
    // Reserve the same 8 MiB for the Windows CLI entry point.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo::rustc-link-arg-bin=pilsner=/STACK:8388608"),
            Ok("gnu") => println!("cargo::rustc-link-arg-bin=pilsner=-Wl,--stack,8388608"),
            _ => {}
        }
    }
}
