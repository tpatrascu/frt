use std::env;
use std::path::{Path, PathBuf};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // It serves the first one, and is a client of the second one.
    for (source, target) in [
        ("interfaces/pane.frt", "ipc_pane.rs"),
        ("../frt-broker/interfaces/shell.frt", "ipc_shell.rs"),
    ] {
        println!("cargo:rerun-if-changed={source}");
        frt_ipc_gen::generate_file(Path::new(source), out.join(target).as_path())
            .unwrap_or_else(|err| panic!("{source} is wrong: {err}"));
    }
}
