fn main() {
    // The target of the running program is the current platform, even if Cargo's
    // config chooses a different default target for a nested runtime build.
    let target =
        std::env::var("TARGET").expect("Cargo provides its target triple to build scripts");
    println!("cargo:rustc-env=ENGINE_TARGET={target}");
}
