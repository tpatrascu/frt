use std::env;
use std::path::PathBuf;

/// The app and the broker read the same file, but an app must not contain the broker.
fn main() {
    let source = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let source = source.join("../frt-broker/interfaces/broker.frt");
    println!("cargo:rerun-if-changed={}", source.display());
    let target = PathBuf::from(env::var("OUT_DIR").unwrap()).join("ipc_broker.rs");
    frt_ipc_gen::generate_file(&source, &target)
        .unwrap_or_else(|err| panic!("the interface of the broker is wrong: {err}"));
}
