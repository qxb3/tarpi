//! Regenerate the generated reference files under docs/plugins/reference.
fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/plugins/reference");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in tarpi_plugin_protocol::docs::all() {
        std::fs::write(dir.join(name), text).unwrap();
    }
    println!("wrote {}", dir.display());
}
