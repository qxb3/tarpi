fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=TARPI_BUILD_TARGET={target}");
    println!("cargo:rerun-if-env-changed=TARGET");
}
