fn main() {
    println!("cargo:rustc-check-cfg=cfg(ort_webgpu)");
    println!("cargo:rustc-check-cfg=cfg(ort_dynamic)");
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    let onnx = std::env::var_os("CARGO_FEATURE_ONNX").is_some();
    let webgpu_target = matches!(
        target.as_str(),
        "x86_64-unknown-linux-gnu" | "x86_64-pc-windows-msvc" | "aarch64-apple-darwin"
    );
    let prebuilt_ort = matches!(
        target.as_str(),
        "x86_64-unknown-linux-gnu"
            | "aarch64-unknown-linux-gnu"
            | "x86_64-pc-windows-msvc"
            | "aarch64-apple-darwin"
    );
    if onnx && !prebuilt_ort {
        println!("cargo:rustc-cfg=ort_dynamic");
    }
    if onnx && webgpu_target {
        println!("cargo:rustc-cfg=ort_webgpu");
    }
    if onnx && target == "x86_64-unknown-linux-gnu" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
    }
    if onnx && target == "aarch64-apple-darwin" {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path");
    }
}
