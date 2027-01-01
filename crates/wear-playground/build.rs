fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        // The compiler recurses over the program; the default of 1 MB is reached by deeply nested code.
        println!("cargo:rustc-link-arg-cdylib=-zstack-size=33554432");
    }
}
