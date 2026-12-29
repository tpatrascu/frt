use std::env;
use std::path::{Path, PathBuf};

/// The app and the UI service read the same file, but an app must not contain the UI service.
fn main() {
    let source = Path::new("../frt-shell/interfaces/pane.frt");
    println!("cargo:rerun-if-changed={}", source.display());
    let target = PathBuf::from(env::var("OUT_DIR").unwrap()).join("ipc_pane.rs");
    frt_ipc_gen::generate_file(source, &target)
        .unwrap_or_else(|err| panic!("the interface of panes is wrong: {err}"));
}
