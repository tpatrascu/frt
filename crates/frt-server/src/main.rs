//! `frt-server` executable: optional encrypted mailbox server with self-sandboxing
//! (`Profile::Server`), first-start setup code + terminal QR, and `account` subcommands.

use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use frt_box::{AccountKey, AccountLimits, AccountOrigin, AccountSecret, validate_contact};
use frt_server::RunningServer;
use frt_server::admin::{
    bind_admin_socket, cli_add_account, cli_get_account, cli_list_accounts, cli_public_code,
    cli_remove_account, cli_set_limits, wait_for_server,
};
use frt_server::check::check;
use frt_server::config::ServerConfig;
use frt_server::setup::{
    SetupCode, hex_decode_32, hex_encode, load_or_create_server_key, render_terminal_qr,
};
use frt_server::watch::account_number;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_shutdown_signal as *const () as usize;
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
}

fn print_usage() {
    eprintln!(
        "Usage:
  frt-server [run] [options]
  frt-server account new [options]
  frt-server account list [options]
  frt-server account limit <account-key-hex> [options]
  frt-server account remove <account-key-hex> [--yes] [options]
  frt-server check [<code>]        Does a server work from this computer? Asks for the code

Common options:
  --config <path>                  Read settings from config file
  --data-dir <dir>                 Data folder (default: frt-server-data)
  --bind <ip>                      Bind IP address (default: 0.0.0.0)
  --port <u16>                     UDP/TCP port (default: 4433)
  --name <name or address>         Under which devices reach this computer, without a port
  --monitoring-port <u16>          Numbers for Prometheus, only on this computer (default: none)
  --no-setup-code                  Create no account at the first start, and print no code. For
                                   services, because their output is kept in a log
  --contact <str>                  Operator contact string
  --open-registration              Enable open self-registration (D5)
  --conn-log-retention-secs <u64>  Connection-log retention in seconds (default: 2592000)
  --max-bytes <u64>                Account total byte limit
  --max-space-bytes <u64>          Per-space byte limit
  --max-spaces <u32>               Max active spaces per account
  --max-keys-per-space <u32>       Max keys per space
  --max-streams-per-space <u32>    Max concurrent streams per space
  --max-pieces-per-hour <u32>      Max pieces per device per hour
  --max-bytes-per-hour <u64>       Max bytes per device per hour"
    );
}

#[derive(Default)]
struct LimitOverrides {
    max_bytes: Option<u64>,
    max_space_bytes: Option<u64>,
    max_spaces: Option<u32>,
    max_keys_per_space: Option<u32>,
    max_streams_per_space: Option<u32>,
    max_pieces_per_device_hour: Option<u32>,
    max_bytes_per_device_hour: Option<u64>,
}

impl LimitOverrides {
    fn apply(&self, mut base: AccountLimits) -> AccountLimits {
        if let Some(v) = self.max_bytes {
            base.max_bytes = v;
        }
        if let Some(v) = self.max_space_bytes {
            base.max_space_bytes = v;
        }
        if let Some(v) = self.max_spaces {
            base.max_spaces = v;
        }
        if let Some(v) = self.max_keys_per_space {
            base.max_keys_per_space = v;
        }
        if let Some(v) = self.max_streams_per_space {
            base.max_streams_per_space = v;
        }
        if let Some(v) = self.max_pieces_per_device_hour {
            base.max_pieces_per_device_hour = v;
        }
        if let Some(v) = self.max_bytes_per_device_hour {
            base.max_bytes_per_device_hour = v;
        }
        base
    }

    fn any_set(&self) -> bool {
        self.max_bytes.is_some()
            || self.max_space_bytes.is_some()
            || self.max_spaces.is_some()
            || self.max_keys_per_space.is_some()
            || self.max_streams_per_space.is_some()
            || self.max_pieces_per_device_hour.is_some()
            || self.max_bytes_per_device_hour.is_some()
    }
}

struct ParsedCommon {
    cfg: ServerConfig,
    limits: LimitOverrides,
    account_key_arg: Option<String>,
    account_contact_arg: Option<String>,
    yes: bool,
    no_setup_code: bool,
    positionals: Vec<String>,
}

fn parse_options(args: &[String]) -> Result<ParsedCommon, String> {
    // First pass: find `--config` so file settings form the base before CLI overrides.
    let mut cfg = ServerConfig::default();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--config" {
            let path = args
                .get(i + 1)
                .ok_or_else(|| "missing value for --config".to_owned())?;
            cfg = ServerConfig::load(&PathBuf::from(path)).map_err(|e| e.to_string())?;
            i += 2;
        } else {
            i += 1;
        }
    }

    let mut limits = LimitOverrides::default();
    let mut account_key_arg = None;
    let mut account_contact_arg = None;
    let mut yes = false;
    let mut no_setup_code = false;
    let mut positionals = Vec::new();

    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        let next_val = |idx: &mut usize, flag: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match arg.as_str() {
            "--config" => {
                idx += 1;
            }
            "--data-dir" => {
                cfg.data_dir = PathBuf::from(next_val(&mut idx, "--data-dir")?);
            }
            "--bind" => {
                let s = next_val(&mut idx, "--bind")?;
                cfg.bind_ip = s
                    .parse::<IpAddr>()
                    .map_err(|_| format!("invalid --bind IP `{s}`"))?;
            }
            "--port" => {
                let s = next_val(&mut idx, "--port")?;
                cfg.port = s
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --port `{s}`"))?;
            }
            "--name" => {
                cfg.name = Some(next_val(&mut idx, "--name")?);
            }
            "--monitoring-port" => {
                let s = next_val(&mut idx, "--monitoring-port")?;
                cfg.monitoring_port = s
                    .parse()
                    .map_err(|_| format!("invalid --monitoring-port `{s}`"))?;
            }
            "--no-setup-code" => {
                no_setup_code = true;
            }
            "--contact" => {
                let c = next_val(&mut idx, "--contact")?;
                account_contact_arg = Some(c.clone());
                cfg.contact = Some(c);
            }
            "--open-registration" => {
                cfg.registration.open_registration = true;
            }
            "--max-open-accounts" => {
                let s = next_val(&mut idx, "--max-open-accounts")?;
                cfg.registration.max_open_accounts = s
                    .parse()
                    .map_err(|_| format!("invalid --max-open-accounts `{s}`"))?;
            }
            "--max-signups-per-ip-hour" => {
                let s = next_val(&mut idx, "--max-signups-per-ip-hour")?;
                cfg.registration.max_signups_per_ip_hour = s
                    .parse()
                    .map_err(|_| format!("invalid --max-signups-per-ip-hour `{s}`"))?;
            }
            "--conn-log-retention-secs" => {
                let s = next_val(&mut idx, "--conn-log-retention-secs")?;
                cfg.conn_log_retention_secs = s
                    .parse()
                    .map_err(|_| format!("invalid --conn-log-retention-secs `{s}`"))?;
            }
            "--key" => {
                account_key_arg = Some(next_val(&mut idx, "--key")?);
            }
            "--max-bytes" => {
                let s = next_val(&mut idx, "--max-bytes")?;
                limits.max_bytes = Some(
                    s.parse()
                        .map_err(|_| format!("invalid --max-bytes `{s}`"))?,
                );
            }
            "--max-space-bytes" => {
                let s = next_val(&mut idx, "--max-space-bytes")?;
                limits.max_space_bytes = Some(
                    s.parse()
                        .map_err(|_| format!("invalid --max-space-bytes `{s}`"))?,
                );
            }
            "--max-spaces" => {
                let s = next_val(&mut idx, "--max-spaces")?;
                limits.max_spaces = Some(
                    s.parse()
                        .map_err(|_| format!("invalid --max-spaces `{s}`"))?,
                );
            }
            "--max-keys-per-space" => {
                let s = next_val(&mut idx, "--max-keys-per-space")?;
                limits.max_keys_per_space = Some(
                    s.parse()
                        .map_err(|_| format!("invalid --max-keys-per-space `{s}`"))?,
                );
            }
            "--max-streams-per-space" => {
                let s = next_val(&mut idx, "--max-streams-per-space")?;
                limits.max_streams_per_space = Some(
                    s.parse()
                        .map_err(|_| format!("invalid --max-streams-per-space `{s}`"))?,
                );
            }
            "--max-pieces-per-hour" => {
                let s = next_val(&mut idx, "--max-pieces-per-hour")?;
                limits.max_pieces_per_device_hour = Some(
                    s.parse()
                        .map_err(|_| format!("invalid --max-pieces-per-hour `{s}`"))?,
                );
            }
            "--max-bytes-per-hour" => {
                let s = next_val(&mut idx, "--max-bytes-per-hour")?;
                limits.max_bytes_per_device_hour = Some(
                    s.parse()
                        .map_err(|_| format!("invalid --max-bytes-per-hour `{s}`"))?,
                );
            }
            "--yes" | "-y" => {
                yes = true;
            }
            "--help" | "-h" => {
                print_usage();
                process::exit(0);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option `{other}`"));
            }
            pos => {
                positionals.push(pos.to_owned());
            }
        }
        idx += 1;
    }

    cfg.default_limits = limits.apply(cfg.default_limits);
    cfg.validate().map_err(|e| e.to_string())?;
    Ok(ParsedCommon {
        cfg,
        limits,
        account_key_arg,
        account_contact_arg,
        yes,
        no_setup_code,
        positionals,
    })
}

fn run_server(mut cfg: ServerConfig, no_setup_code: bool) -> Result<(), String> {
    // The sandbox does not allow to ask for the current folder, which fdb does for a relative path.
    cfg.data_dir = std::path::absolute(&cfg.data_dir)
        .map_err(|e| format!("data_dir {}: {e}", cfg.data_dir.display()))?;
    // Prepare folder, server.key, and admin.sock BEFORE self-sandboxing, while single-threaded!
    fs::create_dir_all(&cfg.data_dir)
        .map_err(|e| format!("create data_dir {}: {e}", cfg.data_dir.display()))?;
    fs::create_dir_all(cfg.mailbox_dir()).map_err(|e| format!("create mailbox dir: {e}"))?;
    fs::create_dir_all(cfg.connlog_dir()).map_err(|e| format!("create connlog dir: {e}"))?;

    // The socket first: whoever finds the key at the first start can also reach the server.
    let admin_listener =
        bind_admin_socket(&cfg.admin_socket_path()).map_err(|e| format!("bind admin.sock: {e}"))?;
    let (server_secret, is_first_start) = load_or_create_server_key(&cfg.server_key_path())
        .map_err(|e| format!("load/create server.key: {e}"))?;

    // Install async-signal-safe SIGINT/SIGTERM handlers before locking down.
    install_signal_handlers();

    // Lock the process into Profile::Server while STILL SINGLE-THREADED so every thread spawned
    // afterwards (tokio workers, iroh QUIC tasks, fdb writer/threads) inherits Landlock,
    // PR_SET_MDWE, and the seccomp filter!
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let abi = frt_sandbox::apply_server_sandbox(&cfg.data_dir)
            .map_err(|e| format!("apply_server_sandbox failed: {e}"))?;
        eprintln!(
            "frt-server: sandbox Profile::Server active (Landlock ABI {abi}, folder={})",
            cfg.data_dir.display()
        );
    }

    // Now build the tokio runtime and start fdb + iroh inside the active sandbox!
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to start tokio runtime: {e}"))?;

    rt.block_on(async move {
        let server = RunningServer::start_prepared(
            &cfg,
            server_secret,
            is_first_start && !no_setup_code,
            Some(admin_listener),
        )
        .await?;

        if let Some(info) = &server.first_start {
            println!("First start initialized.");
            println!("SERVER_KEY {}", hex_encode(&server.server_key.0));
            println!(
                "FIRST_ACCOUNT_KEY {}",
                hex_encode(&info.first_account_key.0)
            );
            println!("SETUP_CODE {}", info.encoded_code);
            println!();
            print!("{}", info.qr_terminal);
        } else if server.engine.list_accounts().await?.is_empty() {
            println!("There is no account yet. `frt-server account new` creates one.");
        }
        if let Some(addr) = server.monitoring_addr {
            println!("MONITORING http://{addr}/metrics");
        }
        println!(
            "LISTENING {} {}",
            server.bound_addr,
            hex_encode(&server.server_key.0)
        );
        let _ = io::stdout().flush();

        let engine = server.engine.clone();
        while !SHUTDOWN_REQUESTED.load(Ordering::SeqCst) && engine.failure().is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        server.shutdown().await;
        // Systemd starts it again, with what is on disk.
        match engine.failure() {
            Some(reason) => Err(reason.to_owned()),
            None => Ok(()),
        }
    })
}

fn run_account_cli(subcmd: &str, args: &[String]) -> Result<(), String> {
    let parsed = parse_options(args)?;
    let data_dir = &parsed.cfg.data_dir;
    wait_for_server(data_dir);

    match subcmd {
        "new" => {
            if let Some(c) = &parsed.account_contact_arg {
                validate_contact(Some(c.as_str())).map_err(|e| e.to_string())?;
            }
            let limits = parsed.limits.apply(parsed.cfg.default_limits);
            limits.validate().map_err(|e| e.to_string())?;

            let (acct_key, generated_seed) = if let Some(key_hex) = &parsed.account_key_arg {
                let raw = hex_decode_32(key_hex)
                    .ok_or_else(|| "invalid --key: expected 64 hex characters".to_owned())?;
                (AccountKey(raw), None)
            } else {
                let secret = AccountSecret::generate().map_err(|e| e.to_string())?;
                (secret.public(), Some(secret.to_seed()))
            };

            cli_add_account(
                data_dir,
                acct_key,
                parsed.account_contact_arg.clone(),
                limits,
            )?;
            println!("ACCOUNT_KEY {}", hex_encode(&acct_key.0));

            if let Some(seed) = generated_seed {
                let code = SetupCode {
                    account_seed: Some(seed),
                    ..cli_public_code(data_dir, &parsed.cfg)?
                };
                let encoded = code.encode().map_err(|e| e.to_string())?;
                println!("SETUP_CODE {encoded}");
                if let Ok(qr) = render_terminal_qr(&encoded) {
                    print!("{qr}");
                }
                println!(
                    "With this code, devices connect to {}",
                    code.addresses.join(", ")
                );
            }
            Ok(())
        }
        "list" => {
            let accounts = cli_list_accounts(data_dir)?;
            if accounts.is_empty() {
                println!("No accounts.");
                return Ok(());
            }
            for a in accounts {
                let origin = match a.origin {
                    AccountOrigin::Admin => "admin",
                    AccountOrigin::OpenRegistration => "open",
                };
                let contact = a.contact.as_deref().unwrap_or("-");
                println!(
                    "{}\tnumber={}\torigin={}\tspaces={}/{}\tbytes={}/{} (numbered={}, protected={})\tspace_limit={}\tcontact={}",
                    hex_encode(&a.key.0),
                    account_number(a.key),
                    origin,
                    a.active_spaces,
                    a.limits.max_spaces,
                    a.bytes_used,
                    a.limits.max_bytes,
                    a.numbered_bytes,
                    a.protected_bytes,
                    a.limits.max_space_bytes,
                    contact
                );
            }
            Ok(())
        }
        "limit" => {
            let key_hex = parsed
                .positionals
                .first()
                .or(parsed.account_key_arg.as_ref())
                .ok_or_else(|| {
                    "usage: frt-server account limit <account-key-hex> [flags]".to_owned()
                })?;
            let raw = hex_decode_32(key_hex)
                .ok_or_else(|| "invalid account key: expected 64 hex characters".to_owned())?;
            let acct_key = AccountKey(raw);
            if !parsed.limits.any_set() {
                return Err("specify at least one limit flag (e.g. --max-bytes, --max-space-bytes, --max-spaces)".into());
            }
            let current = cli_get_account(data_dir, acct_key)?
                .ok_or_else(|| "account not found".to_owned())?;
            let updated = parsed.limits.apply(current.limits);
            updated.validate().map_err(|e| e.to_string())?;
            cli_set_limits(data_dir, acct_key, updated)?;
            println!(
                "UPDATED {}\tmax_bytes={}\tmax_space_bytes={}\tmax_spaces={}\tmax_keys_per_space={}",
                hex_encode(&acct_key.0),
                updated.max_bytes,
                updated.max_space_bytes,
                updated.max_spaces,
                updated.max_keys_per_space
            );
            Ok(())
        }
        "remove" => {
            let key_hex = parsed
                .positionals
                .first()
                .or(parsed.account_key_arg.as_ref())
                .ok_or_else(|| {
                    "usage: frt-server account remove <account-key-hex> [--yes]".to_owned()
                })?;
            let raw = hex_decode_32(key_hex)
                .ok_or_else(|| "invalid account key: expected 64 hex characters".to_owned())?;
            let acct_key = AccountKey(raw);
            let summary = cli_get_account(data_dir, acct_key)?
                .ok_or_else(|| "account not found".to_owned())?;

            let origin = match summary.origin {
                AccountOrigin::Admin => "admin",
                AccountOrigin::OpenRegistration => "open",
            };
            println!("About to permanently delete account:");
            println!("  Account key:     {}", hex_encode(&summary.key.0));
            println!("  Origin:          {origin}");
            if let Some(c) = &summary.contact {
                println!("  Contact:         {c}");
            }
            println!("  Active spaces:   {}", summary.active_spaces);
            println!(
                "  Stored bytes:    {} (numbered={}, protected={})",
                summary.bytes_used, summary.numbered_bytes, summary.protected_bytes
            );

            if !parsed.yes {
                print!("Type 'yes' to delete this account and all of its spaces/pieces: ");
                let _ = io::stdout().flush();
                let mut answer = String::new();
                io::stdin()
                    .read_line(&mut answer)
                    .map_err(|e| format!("failed to read confirmation: {e}"))?;
                let trimmed = answer.trim();
                if trimmed != "yes" && trimmed != "y" {
                    println!("Aborted; nothing was deleted.");
                    return Ok(());
                }
            }

            cli_remove_account(data_dir, acct_key)?;
            println!("REMOVED {}", hex_encode(&acct_key.0));
            Ok(())
        }
        other => Err(format!(
            "unknown account subcommand `{other}` (expected new|list|limit|remove)"
        )),
    }
}

fn run_check(args: &[String]) -> Result<(), String> {
    let text = match args {
        [] => {
            if io::stdin().is_terminal() {
                print!("Code of the server: ");
                let _ = io::stdout().flush();
            }
            let mut line = String::new();
            io::stdin()
                .read_line(&mut line)
                .map_err(|e| format!("read the code: {e}"))?;
            line
        }
        [code] => code.clone(),
        _ => return Err("usage: frt-server check [<code>]".into()),
    };
    let code = SetupCode::decode(&text).map_err(|e| e.to_string())?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to start tokio runtime: {e}"))?;
    rt.block_on(check(&code, |step| println!("ok: {step}")))?;
    println!("The server works.");
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("account") => match args.get(1).map(String::as_str) {
            Some(sub) => run_account_cli(sub, &args[2..]),
            None => Err("missing account subcommand (expected new|list|limit|remove)".into()),
        },
        Some("check") => run_check(&args[1..]),
        Some("run") => parse_options(&args[1..]).and_then(|p| run_server(p.cfg, p.no_setup_code)),
        Some("--help" | "-h") => {
            print_usage();
            Ok(())
        }
        _ => parse_options(&args).and_then(|p| run_server(p.cfg, p.no_setup_code)),
    };

    if let Err(err) = result {
        eprintln!("frt-server: {err}");
        process::exit(1);
    }
}
