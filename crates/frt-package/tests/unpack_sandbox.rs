//! Phase C exit-check test: pack a real executable into a signed `.frt` package, unpack and commit
//! it into `apps/<hash>/`, mount it read-only at `/app` inside `bubblewrap` (matching
//! `MountLayout::AppPackage`), run `/app/bin/app`, and verify the app sees `/app` strictly
//! read-only with exact `0555`/`0444` modes and cannot write, create, unlink, mkdir, or `chmod`.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use frt_package::{
    READONLY_EXEC_MODE, READONLY_FILE_MODE, SigningKey, format_publisher_key, pack_entries_to_vec,
    remove_readonly_tree, unpack_file,
};

const BWRAP_PATH: &str = "/usr/bin/bwrap";
const CHILD_FLAG: &str = "--verify-in-sandbox";
const ASSET_CONTENT: &[u8] = b"hello from read-only /app/assets\n";

fn assert_ro_err(res: io::Result<impl std::fmt::Debug>, op: &str) {
    let err = res.expect_err(&format!("{op} unexpectedly succeeded inside /app"));
    let raw = err.raw_os_error();
    assert!(
        matches!(raw, Some(libc::EROFS) | Some(libc::EACCES)),
        "{op} failed with unexpected errno {raw:?} ({err})"
    );
}

fn mode_bits(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn run_child_in_sandbox() {
    // 1. Verify expected read-only files and exact permissions under `/app`.
    assert_eq!(mode_bits(Path::new("/app")), READONLY_EXEC_MODE);
    assert_eq!(mode_bits(Path::new("/app/bin")), READONLY_EXEC_MODE);
    assert_eq!(mode_bits(Path::new("/app/bin/app")), READONLY_EXEC_MODE);
    assert_eq!(
        mode_bits(Path::new("/app/manifest.toml")),
        READONLY_FILE_MODE
    );
    assert_eq!(mode_bits(Path::new("/app/assets")), READONLY_EXEC_MODE);
    assert_eq!(
        mode_bits(Path::new("/app/assets/hello.txt")),
        READONLY_FILE_MODE
    );

    let manifest = fs::read_to_string("/app/manifest.toml").expect("read /app/manifest.toml");
    assert!(manifest.contains("name = \"SandboxRoApp\""));
    assert_eq!(
        fs::read("/app/assets/hello.txt").expect("read /app/assets/hello.txt"),
        ASSET_CONTENT
    );

    // 2. Verify every write, create, mkdir, unlink, and chmod attempt inside `/app` is rejected.
    assert_ro_err(
        OpenOptions::new().write(true).open("/app/manifest.toml"),
        "open(/app/manifest.toml, O_WRONLY)",
    );
    assert_ro_err(
        OpenOptions::new()
            .read(true)
            .write(true)
            .open("/app/manifest.toml"),
        "open(/app/manifest.toml, O_RDWR)",
    );
    assert_ro_err(
        OpenOptions::new().write(true).open("/app/bin/app"),
        "open(/app/bin/app, O_WRONLY)",
    );
    assert_ro_err(
        OpenOptions::new().write(true).open("/app/assets/hello.txt"),
        "open(/app/assets/hello.txt, O_WRONLY)",
    );
    assert_ro_err(File::create("/app/new.txt"), "create(/app/new.txt)");
    assert_ro_err(File::create("/app/bin/new.txt"), "create(/app/bin/new.txt)");
    assert_ro_err(
        File::create("/app/assets/new.txt"),
        "create(/app/assets/new.txt)",
    );
    assert_ro_err(fs::create_dir("/app/evil"), "mkdir(/app/evil)");
    assert_ro_err(
        fs::remove_file("/app/manifest.toml"),
        "unlink(/app/manifest.toml)",
    );
    assert_ro_err(
        fs::remove_file("/app/assets/hello.txt"),
        "unlink(/app/assets/hello.txt)",
    );
    assert_ro_err(
        fs::set_permissions("/app", fs::Permissions::from_mode(0o700)),
        "chmod(/app, 0700)",
    );
    assert_ro_err(
        fs::set_permissions("/app/manifest.toml", fs::Permissions::from_mode(0o600)),
        "chmod(/app/manifest.toml, 0600)",
    );
    assert_ro_err(
        fs::set_permissions("/app/bin/app", fs::Permissions::from_mode(0o700)),
        "chmod(/app/bin/app, 0700)",
    );

    println!("frt-package [unpack-sandbox]: OK");
}

fn run_host_test() {
    assert!(
        Path::new(BWRAP_PATH).is_file(),
        "bubblewrap not found at {BWRAP_PATH}"
    );

    let root = PathBuf::from(format!("/var/tmp/frt-pkg-sandbox-{}", std::process::id()));
    let _ = remove_readonly_tree(&root);
    fs::create_dir_all(&root).unwrap();

    let result = std::panic::catch_unwind(|| {
        let apps = root.join("apps");
        let pkg_path = root.join("sandbox-app.frt");

        let exe_bytes = fs::read(std::env::current_exe().unwrap()).unwrap();
        let key = SigningKey::from_bytes(&[0x99; 32]);
        let manifest = format!(
            "[app]\nname = \"SandboxRoApp\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            format_publisher_key(&key.verifying_key().to_bytes()),
        );
        let (pkg_bytes, _) = pack_entries_to_vec(
            &[
                ("manifest.toml", manifest.as_bytes()),
                ("bin/app", &exe_bytes),
                ("assets/hello.txt", ASSET_CONTENT),
            ],
            &key,
        )
        .unwrap();
        fs::write(&pkg_path, &pkg_bytes).unwrap();

        let installed = unpack_file(&pkg_path, &apps).unwrap().commit().unwrap();

        // Mount `apps/<hash>` read-only at `/app` using FRT's exact `bwrap` base isolation flags.
        let mut args: Vec<OsString> = vec![
            "--unshare-all".into(),
            "--unshare-user".into(),
            "--disable-userns".into(),
            "--cap-drop".into(),
            "ALL".into(),
            "--die-with-parent".into(),
            "--clearenv".into(),
            "--new-session".into(),
            "--ro-bind".into(),
            "/usr/lib".into(),
            "/usr/lib".into(),
            "--symlink".into(),
            "usr/lib".into(),
            "/lib".into(),
        ];
        if Path::new("/usr/lib64").exists() {
            args.extend([
                "--ro-bind".into(),
                "/usr/lib64".into(),
                "/usr/lib64".into(),
                "--symlink".into(),
                "usr/lib64".into(),
                "/lib64".into(),
            ]);
        }
        if Path::new("/etc/ld.so.cache").exists() {
            args.extend([
                "--ro-bind".into(),
                "/etc/ld.so.cache".into(),
                "/etc/ld.so.cache".into(),
            ]);
        }
        args.extend([
            "--dir".into(),
            "/tmp".into(),
            "--dir".into(),
            "/dev".into(),
            "--dev-bind".into(),
            "/dev/null".into(),
            "/dev/null".into(),
            "--ro-bind".into(),
            installed.path.as_os_str().to_os_string(),
            "/app".into(),
            "--remount-ro".into(),
            "/".into(),
            "--".into(),
            "/app/bin/app".into(),
            CHILD_FLAG.into(),
        ]);

        let out = Command::new(BWRAP_PATH).args(&args).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && stdout.contains("frt-package [unpack-sandbox]: OK"),
            "sandboxed /app check failed ({}): stdout={stdout} stderr={stderr}",
            out.status
        );

        remove_readonly_tree(&installed.path).unwrap();
        assert!(!installed.path.exists());
    });

    let _ = remove_readonly_tree(&root);
    assert!(!root.exists(), "temp test root was not cleaned up");
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

fn main() {
    if std::env::args().any(|a| a == CHILD_FLAG) {
        run_child_in_sandbox();
    } else {
        run_host_test();
    }
}
