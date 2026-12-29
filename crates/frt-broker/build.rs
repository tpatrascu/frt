use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    for name in ["broker", "shell"] {
        let source = manifest_dir.join(format!("interfaces/{name}.frt"));
        println!("cargo:rerun-if-changed={}", source.display());
        let target = out_dir.join(format!("ipc_{name}.rs"));
        frt_ipc_gen::generate_file(&source, &target)
            .unwrap_or_else(|e| panic!("failed to generate the bindings of {name}: {e}"));
    }
}
