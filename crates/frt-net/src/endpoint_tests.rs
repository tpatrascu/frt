use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;
use crate::test_ports;

fn secret(number: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([number; 32])
}

/// Everything that is set, as text. iroh offers no other way to read it.
#[test]
fn nobody_else_takes_part() {
    let settings = format!("{:?}", builder(&secret(1)));
    for expected in [
        "address_lookup: []",
        "address_lookup_user_data: None",
        "proxy_url: None",
        "dns_resolver: Some(",
        // No socket yet, and no relay.
        "transports: []",
        "portmapper_config: Disabled",
        "https_probes: false",
        "captive_portal_check: false",
        "keylog: false",
        "configured_addrs: {}",
    ] {
        assert!(settings.contains(expected), "{expected} in {settings}");
    }
}

#[test]
fn the_limits_of_a_connection_are_set() {
    let settings = format!("{:?}", builder(&secret(1)));
    for expected in [
        "max_concurrent_bidi_streams: 0",
        "max_concurrent_uni_streams: 8",
        "stream_receive_window: 262144",
        "receive_window: 2097152",
        "send_window: 2097152",
        "datagram_receive_buffer_size: None",
        "max_idle_timeout: Some(9000)",
    ] {
        assert!(settings.contains(expected), "{expected} in {settings}");
    }
}

#[tokio::test]
async fn a_port_is_used_again_unless_somebody_has_it() {
    let open = |number, port| {
        let none = &[];
        async move { open(&secret(number), port, none, Scope::ThisComputer).await }
    };
    // One that the system gives to nobody else between closing and opening.
    let wish = test_ports::free_port();
    let first = open(1, Some(wish)).await.unwrap();
    assert_eq!(first.port, wish);
    let other = open(2, Some(first.port)).await.unwrap();
    assert_ne!(other.port, first.port);
    first.endpoint.close().await;
    let port = first.port;
    drop(first);
    // Its tasks can keep it for a moment, which is what the next test is about.
    let is_free = || {
        let v4 = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_ok();
        v4 && UdpSocket::bind((Ipv6Addr::LOCALHOST, port)).is_ok()
    };
    let begin = Instant::now();
    while !is_free() {
        assert!(begin.elapsed() < BUSY, "nobody gives it back");
        sleep(Duration::from_millis(10)).await;
    }
    let again = open(1, Some(port)).await.unwrap();
    assert_eq!(again.port, port);
}

#[tokio::test]
async fn a_port_that_is_still_taken_for_a_moment_is_used_again() {
    let port = test_ports::free_port();
    let first = open(&secret(1), Some(port), &[], Scope::ThisComputer)
        .await
        .unwrap();
    assert_eq!(first.port, port);
    let holds = tokio::spawn(async move {
        sleep(Duration::from_millis(300)).await;
        first.endpoint.close().await;
    });
    let again = open_again(&secret(1), port, &[], Scope::ThisComputer).await;
    let again = again.unwrap();
    assert_eq!(again.port, port);
    holds.await.unwrap();
    // Somebody else keeps it.
    let other = open_again(&secret(2), port, &[], Scope::ThisComputer).await;
    assert_ne!(other.unwrap().port, port);
}

fn workspace() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(2).unwrap().to_path_buf()
}

/// The original wakes up the computer every 15 s, see `third_party/netwatch/README.md`. After an update of
/// iroh, cargo would use it again without an error.
#[test]
fn iroh_uses_the_netwatch_that_was_changed() {
    let lock = std::fs::read_to_string(workspace().join("Cargo.lock")).unwrap();
    let packages = lock.split("[[package]]");
    let used: Vec<_> = packages
        .filter(|p| p.contains("\nname = \"netwatch\"\n"))
        .collect();
    assert_eq!(used.len(), 1);
    // One from the repository has no source.
    assert!(!used[0].contains("\nsource = "), "{}", used[0]);
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "target") {
                sources(&path, found);
            }
        } else if path.extension().is_some_and(|e| e == "rs" || e == "toml") {
            found.push(path);
        }
    }
}

#[test]
fn only_this_file_creates_an_endpoint() {
    let mut files = Vec::new();
    sources(&workspace().join("crates"), &mut files);
    assert!(files.len() > 100, "{}", files.len());
    // Put together here, or this file would contain them.
    let nowhere = [
        ["presets::", "N0"].concat(),
        ["iroh.", "link"].concat(),
        ["n0.", "computer"].concat(),
        ["proxy_", "from_env"].concat(),
    ];
    let only_here = [
        ["Endpoint::", "builder"].concat(),
        ["Endpoint::", "bind"].concat(),
        ["presets::", "Minimal"].concat(),
    ];
    let mut places = 0;
    for file in files {
        let content = std::fs::read_to_string(&file).unwrap();
        for text in &nowhere {
            assert!(!content.contains(text), "{text} in {}", file.display());
        }
        // The mailbox is another program, and runs on a server.
        let is_server = (file.components()).any(|part| part.as_os_str() == "frt-server");
        if !is_server && only_here.iter().any(|text| content.contains(text)) {
            assert!(
                file.ends_with("frt-net/src/endpoint.rs"),
                "{}",
                file.display()
            );
            places += 1;
        }
    }
    assert_eq!(places, 1);
}

fn cargo_tree(arguments: &[&str]) -> String {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--offline", "--locked", "--prefix", "none"])
        .args(arguments)
        .current_dir(workspace())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn iroh_has_only_the_features_that_we_want() {
    let tree = cargo_tree(&["-p", "frt-net", "-e", "features,normal"]);
    let used = |text: &str| tree.lines().any(|line| line.starts_with(text));
    assert!(used("iroh v1.7.0"), "{tree}");
    assert!(used("iroh feature \"tls-ring\""), "{tree}");
    for unwanted in [
        "iroh feature \"default\"",
        "iroh feature \"metrics\"",
        "iroh feature \"portmapper\"",
        "iroh feature \"platform-verifier\"",
        "iroh feature \"unstable",
        "iroh feature \"test-utils\"",
        "portmapper v",
        "igd-next v",
    ] {
        assert!(!used(unwanted), "{unwanted}");
    }
}

/// 150 packages that face the network stay away from keys and data. The random runs use the rules
/// of this crate, and the mailbox runs on a server. Neither is near the data of a user.
#[test]
fn nobody_else_depends_on_iroh() {
    let users = cargo_tree(&["--workspace", "-i", "iroh", "-e", "normal,build"]);
    let ours = users.lines().filter(|line| line.starts_with("frt"));
    let mut ours: Vec<_> = ours.filter_map(|line| line.split(' ').next()).collect();
    ours.sort_unstable();
    ours.dedup();
    assert_eq!(ours, ["frt-net", "frt-server", "frt-sim"]);
}
