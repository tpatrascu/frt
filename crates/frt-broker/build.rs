use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    // What the sync service says is described where it is, but its crate has the whole network in it.
    let interfaces = [
        ("interfaces/broker.frt", "ipc_broker.rs"),
        ("interfaces/shell.frt", "ipc_shell.rs"),
        ("../frt-net/interfaces/sync.frt", "ipc_sync.rs"),
    ];
    for (from, to) in interfaces {
        let in_path = manifest_dir.join(from);
        println!("cargo:rerun-if-changed={}", in_path.display());
        frt_ipc_gen::generate_file(&in_path, out_dir.join(to))
            .unwrap_or_else(|e| panic!("failed to generate IPC bindings of {from}: {e}"));
    }
}
