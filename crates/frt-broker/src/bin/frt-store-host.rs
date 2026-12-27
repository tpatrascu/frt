//! Sandboxed `frt-store` host binary:
//! - `--self-test <db_dir>`
//! - `--reopen-check <db_dir>`
//! - `--check`
//! - `--serve <db_dir> [--demo | --seed-demo]`

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::env;
use std::path::PathBuf;
use std::process;

use frt_broker::store_host::*;

fn serve(dir: &str, demo: Option<bool>) -> Result<(), String> {
    match run_serve(&PathBuf::from(dir), demo)? {
        ServeEnd::Closed => Ok(()),
        ServeEnd::Reopen => process::exit(REOPEN_EXIT_CODE),
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.as_slice() {
        [flag] if flag == "--check" => run_check(),
        [flag, dir] if flag == "--self-test" => run_self_test(&PathBuf::from(dir)),
        [flag, dir] if flag == "--reopen-check" => run_reopen_check(&PathBuf::from(dir)),
        [flag, dir] if flag == "--serve" => serve(dir, None),
        [flag, dir, opt]
            if flag == "--serve" && matches!(opt.as_str(), "--demo" | "--seed-demo") =>
        {
            serve(dir, Some(opt == "--seed-demo"))
        }
        _ => {
            eprintln!(
                "usage: frt-store-host (--check | --self-test <dir> | --reopen-check <dir> | --serve <dir> [--demo | --seed-demo])"
            );
            process::exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("frt-store-host: {e}");
        process::exit(1);
    }
}
