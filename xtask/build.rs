fn main() {
    // The target of the running xtask is the current platform, even if Cargo's
    // config chooses a different default target for the nested runtime build.
    let target =
        std::env::var("TARGET").expect("Cargo provides its target triple to build scripts");
    println!("cargo:rustc-env=XTASK_TARGET={target}");
}
