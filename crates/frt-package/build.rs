use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let in_path = manifest_dir.join("interfaces/package.frt");
    println!("cargo:rerun-if-changed={}", in_path.display());

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let out_path = out_dir.join("package_wire.rs");
    frt_ipc_gen::generate_file(&in_path, &out_path)
        .unwrap_or_else(|e| panic!("failed to generate package index bindings: {e}"));
}
