use std::env;
use std::path::PathBuf;

/// The app and the store read the same file, but an app must not contain the store.
fn main() {
    let source = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let source = source.join("../frt-store/interfaces/store.frt");
    println!("cargo:rerun-if-changed={}", source.display());
    let target = PathBuf::from(env::var("OUT_DIR").unwrap()).join("ipc_store.rs");
    frt_ipc_gen::generate_file(&source, &target)
        .unwrap_or_else(|err| panic!("the interface of the store is wrong: {err}"));
}
