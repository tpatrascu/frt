use std::env;
use std::path::PathBuf;

const FIXTURES: &[&str] = &[
    "database",
    "live_group",
    "broker",
    "connector",
    "sample_v1",
    "sample_v2",
    "sample_v3",
];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let fixtures_dir = manifest_dir.join("../frt-ipc-gen/fixtures");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    for name in FIXTURES {
        let in_path = fixtures_dir.join(format!("{name}.frt"));
        println!("cargo:rerun-if-changed={}", in_path.display());
        let out_path = out_dir.join(format!("ipc_{name}.rs"));
        frt_ipc_gen::generate_file(&in_path, &out_path)
            .unwrap_or_else(|e| panic!("failed to generate {name}: {e}"));
    }
}
