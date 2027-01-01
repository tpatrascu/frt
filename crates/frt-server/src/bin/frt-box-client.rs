//! Small standalone test client binary (`frt-box-client`) for multi-process integration and
//! crash-recovery tests (Phase B exit check: three OS processes — server, Ana, Bob).
//!
//! Encrypts payloads with BLAKE3 keyed stream encryption before calling `Put` so the server only
//! ever receives opaque ciphertext; logs every piece number for which the server returned
//! `PutOutcome::Ok` to `--confirmed-log`, automatically reconnecting across server `SIGKILL`s.
//!
//! `--mode collect` is the other side: it saves every piece of a stream to `--saved-log`, and only
//! then confirms.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Duration, Instant};

use frt_box::{
    ALPN, ConnectionSecret, DoneOutcome, GetOutcome, ListOutcome, News, PutOutcome, PutRequest,
    Request, Response, ServerKey, SpaceTag, StreamId, StreamRef,
};
use frt_server::client::MailboxClient;
use frt_server::setup::hex_decode_32;
use frt_server::wire;
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};

/// Simple deterministic XOR stream encryption with BLAKE3 (test payload obfuscation so plaintext
/// names, titles, and person keys never cross the wire or hit the server disk).
fn encrypt_test_payload(key: &[u8; 32], nonce: u64, plaintext: &[u8]) -> Vec<u8> {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(b"frt-test-client-v1");
    hasher.update(&nonce.to_le_bytes());
    let mut xof = hasher.finalize_xof();
    let mut mask = vec![0u8; plaintext.len()];
    xof.fill(&mut mask);
    plaintext
        .iter()
        .zip(mask.iter())
        .map(|(a, b)| a ^ b)
        .collect()
}

fn make_plaintext(sender_name: &str, person_key_hex: &str, number: u64) -> Vec<u8> {
    format!(
        "{{\"author\":\"{sender_name}\",\"person_key\":\"{person_key_hex}\",\
         \"title\":\"Confidential Quarterly Budget Plan #{number}\",\
         \"body\":\"Sensitive team note authored by {sender_name} item {number}\"}}"
    )
    .into_bytes()
}

struct Args {
    mode: String,
    server_key: ServerKey,
    server_addr: SocketAddr,
    conn_seed: [u8; 32],
    tag: SpaceTag,
    enc_key: [u8; 32],
    sender_name: String,
    person_key_hex: String,
    stream_disc: u8,
    stop_file: Option<PathBuf>,
    confirmed_log: Option<PathBuf>,
    saved_log: Option<PathBuf>,
    verify_numbers: Vec<u64>,
}

fn read_numbers(path: &Path) -> Result<Vec<u64>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(text.lines().filter_map(|l| l.trim().parse().ok()).collect())
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = env::args().skip(1).collect();
    let mut mode = String::new();
    let mut server_key = None;
    let mut server_addr = None;
    let mut conn_seed = None;
    let mut tag = None;
    let mut enc_key = None;
    let mut sender_name = String::from("Ana Kowalski");
    let mut person_key_hex = String::new();
    let mut stream_disc = 1u8;
    let mut stop_file = None;
    let mut confirmed_log = None;
    let mut saved_log = None;
    let mut verify_numbers = Vec::new();

    let mut i = 0;
    while i < argv.len() {
        let next = |i: &mut usize, flag: &str| -> Result<String, String> {
            *i += 1;
            argv.get(*i)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match argv[i].as_str() {
            "--mode" => mode = next(&mut i, "--mode")?,
            "--server-key" => {
                let h = next(&mut i, "--server-key")?;
                server_key = Some(ServerKey(
                    hex_decode_32(&h).ok_or_else(|| "bad --server-key hex".to_owned())?,
                ));
            }
            "--server-addr" => {
                let s = next(&mut i, "--server-addr")?;
                server_addr = Some(s.parse().map_err(|_| format!("bad --server-addr `{s}`"))?);
            }
            "--conn-seed" => {
                let h = next(&mut i, "--conn-seed")?;
                conn_seed =
                    Some(hex_decode_32(&h).ok_or_else(|| "bad --conn-seed hex".to_owned())?);
            }
            "--tag" => {
                let h = next(&mut i, "--tag")?;
                tag = Some(SpaceTag(
                    hex_decode_32(&h).ok_or_else(|| "bad --tag hex".to_owned())?,
                ));
            }
            "--enc-key" => {
                let h = next(&mut i, "--enc-key")?;
                enc_key = Some(hex_decode_32(&h).ok_or_else(|| "bad --enc-key hex".to_owned())?);
            }
            "--sender-name" => sender_name = next(&mut i, "--sender-name")?,
            "--person-key-hex" => person_key_hex = next(&mut i, "--person-key-hex")?,
            "--stream-disc" => {
                stream_disc = next(&mut i, "--stream-disc")?
                    .parse()
                    .map_err(|_| "bad --stream-disc".to_owned())?;
            }
            "--stop-file" => stop_file = Some(PathBuf::from(next(&mut i, "--stop-file")?)),
            "--confirmed-log" => {
                confirmed_log = Some(PathBuf::from(next(&mut i, "--confirmed-log")?))
            }
            "--saved-log" => saved_log = Some(PathBuf::from(next(&mut i, "--saved-log")?)),
            "--verify-file" => {
                verify_numbers = read_numbers(&PathBuf::from(next(&mut i, "--verify-file")?))?;
            }
            other => return Err(format!("unknown arg `{other}`")),
        }
        i += 1;
    }

    Ok(Args {
        mode,
        server_key: server_key.ok_or("missing --server-key")?,
        server_addr: server_addr.ok_or("missing --server-addr")?,
        conn_seed: conn_seed.ok_or("missing --conn-seed")?,
        tag: tag.ok_or("missing --tag")?,
        enc_key: enc_key.ok_or("missing --enc-key")?,
        sender_name,
        person_key_hex,
        stream_disc,
        stop_file,
        confirmed_log,
        saved_log,
        verify_numbers,
    })
}

async fn run_blast(args: Args) -> Result<(), String> {
    let stop_file = args.stop_file.ok_or("blast mode requires --stop-file")?;
    let log_path = args
        .confirmed_log
        .ok_or("blast mode requires --confirmed-log")?;
    let mut log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("open confirmed log: {e}"))?;

    let iroh_secret = SecretKey::from_bytes(&args.conn_seed);
    let endpoint = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr(SocketAddr::from(([127, 0, 0, 1], 0)))
        .map_err(|e| format!("bind client addr: {e}"))?
        .relay_mode(RelayMode::Disabled)
        .clear_address_lookup()
        .secret_key(iroh_secret)
        .bind()
        .await
        .map_err(|e| format!("bind client endpoint: {e}"))?;
    let server_id = EndpointId::from_bytes(&args.server_key.0)
        .map_err(|e| format!("invalid server key: {e}"))?;
    let target = EndpointAddr::new(server_id).with_ip_addr(args.server_addr);

    let stream = StreamRef::numbered(StreamId::derive(args.tag, "env", &[args.stream_disc]));
    let mut next_number: u64 = 1;
    let mut conn: Option<Connection> = None;

    while !stop_file.exists() {
        if conn.is_none() {
            match tokio::time::timeout(
                Duration::from_millis(200),
                endpoint.connect(target.clone(), ALPN),
            )
            .await
            {
                Ok(Ok(c)) => conn = Some(c),
                _ => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                }
            }
        }

        let plaintext = make_plaintext(&args.sender_name, &args.person_key_hex, next_number);
        let cipher = encrypt_test_payload(&args.enc_key, next_number, &plaintext);
        let req = Request::Put(PutRequest {
            tag: args.tag,
            stream,
            number: next_number,
            bytes: cipher,
        });

        let put_res = {
            let c = conn.as_ref().unwrap();
            tokio::time::timeout(Duration::from_millis(180), async {
                let (mut send, mut recv) = c.open_bi().await.map_err(|e| e.to_string())?;
                wire::write_request(&mut send, &req)
                    .await
                    .map_err(|e| e.to_string())?;
                wire::read_response(&mut recv)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
        };

        match put_res {
            Ok(Ok(Response::Put(PutOutcome::Ok))) => {
                writeln!(log_file, "{next_number}").map_err(|e| e.to_string())?;
                log_file.flush().map_err(|e| e.to_string())?;
                next_number += 1;
            }
            Ok(Ok(Response::Put(PutOutcome::RateLimited))) => {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(Ok(other)) => {
                return Err(format!(
                    "unexpected Put outcome for #{next_number}: {other:?}"
                ));
            }
            Ok(Err(_)) | Err(_) => {
                // Server was killed mid-flight: close dead connection and reconnect fast;
                // retrying the same piece number with identical bytes is idempotent!
                if let Some(c) = conn.take() {
                    c.close(iroh::endpoint::VarInt::from_u32(1), b"retry");
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }

    if let Some(c) = conn.take() {
        c.close(iroh::endpoint::VarInt::from_u32(0), b"bye");
    }
    endpoint.close().await;
    Ok(())
}

const ANSWER_LIMIT: Duration = Duration::from_millis(200);

/// What one device has saved, in a file that outlives its connections.
struct Saved {
    log: fs::File,
    /// The sender waits for each answer, so the numbers have no gaps.
    last: u64,
    args: Args,
    stream: StreamRef,
}

impl Saved {
    fn save(&mut self, number: u64, bytes: &[u8]) -> Result<(), String> {
        if number <= self.last {
            return Ok(());
        }
        if number != self.last + 1 {
            return Err(format!("#{number} came after #{}", self.last));
        }
        let plain = make_plaintext(&self.args.sender_name, &self.args.person_key_hex, number);
        if bytes != encrypt_test_payload(&self.args.enc_key, number, &plain) {
            return Err(format!("CORRUPT PIECE #{number}"));
        }
        writeln!(self.log, "{number}").map_err(|e| e.to_string())?;
        self.last = number;
        Ok(())
    }
}

/// `Ok(Err(_))` if the server is gone, and `Err(_)` if something is wrong.
async fn collect_once(
    client: &MailboxClient,
    saved: &mut Saved,
    stop: &Path,
) -> Result<Result<(), String>, String> {
    let (tag, stream) = (saved.args.tag, saved.stream);
    macro_rules! call {
        ($call:expr) => {
            match tokio::time::timeout(ANSWER_LIMIT, $call).await {
                Ok(Ok(answer)) => answer,
                _ => return Ok(Err("no answer".into())),
            }
        };
    }
    let listed = call!(client.list(tag, vec![(stream, saved.last)]));
    let ListOutcome::Streams { position, .. } = listed else {
        return Err("the server has forgotten the device".into());
    };
    loop {
        let got = call!(client.get(tag, stream, saved.last + 1, 1_000_000));
        let GetOutcome::Pieces(pieces) = got else {
            return Err("the server has forgotten the device".into());
        };
        if pieces.is_empty() {
            break;
        }
        for piece in pieces {
            saved.save(piece.number, &piece.bytes)?;
        }
    }
    let mut has = position;
    let mut news = None;
    loop {
        if has > 0 {
            match call!(client.done(tag, has)) {
                DoneOutcome::Ok => {}
                other => return Err(format!("position {has} was not accepted: {other:?}")),
            }
        }
        if stop.exists() {
            return Ok(Ok(()));
        }
        if news.is_none() {
            news = Some(call!(client.accept_news_stream()));
        }
        // Nothing for so long means that the server is gone.
        match call!(news.as_mut().unwrap().next()) {
            News::Behind { .. } => return Ok(Err("behind".into())),
            News::Pieces {
                position, pieces, ..
            } => {
                for piece in pieces.into_iter().filter(|p| p.stream == stream) {
                    let bytes = piece.bytes.ok_or("a small piece came without its bytes")?;
                    saved.save(piece.number, &bytes)?;
                }
                has = position;
            }
        }
    }
}

async fn run_collect(args: Args) -> Result<(), String> {
    let stop = args.stop_file.clone().ok_or("collect needs --stop-file")?;
    let path = args.saved_log.clone().ok_or("collect needs --saved-log")?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    let stream = StreamRef::numbered(StreamId::derive(args.tag, "env", &[args.stream_disc]));
    let mut saved = Saved {
        log,
        last: 0,
        args,
        stream,
    };
    let secret = ConnectionSecret::from_seed(saved.args.conn_seed);
    let (key, address) = (saved.args.server_key, saved.args.server_addr);
    // Without an end, the server would keep a connection that got stuck for a long time.
    let mut closing = tokio::task::JoinSet::new();
    while !stop.exists() {
        let connecting = MailboxClient::connect(&secret, key, address);
        if let Ok(Ok(client)) = tokio::time::timeout(ANSWER_LIMIT, connecting).await {
            // The server is being killed all the time.
            let _ = collect_once(&client, &mut saved, &stop).await?;
            closing.spawn(client.close());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    while closing.join_next().await.is_some() {}
    Ok(())
}

async fn run_verify(args: Args) -> Result<(), String> {
    let secret = ConnectionSecret::from_seed(args.conn_seed);
    let stream = StreamRef::numbered(StreamId::derive(args.tag, "env", &[args.stream_disc]));
    let deadline = Instant::now() + Duration::from_secs(10);
    let client = loop {
        match MailboxClient::connect(&secret, args.server_key, args.server_addr).await {
            Ok(c) => break c,
            Err(e) => {
                if Instant::now() >= deadline {
                    return Err(format!("verify connect timed out: {e}"));
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    };

    let mut fetched = std::collections::BTreeMap::<u64, Vec<u8>>::new();
    let mut cursor = 1u64;
    loop {
        match client.get(args.tag, stream, cursor, 1_000_000).await? {
            GetOutcome::Unknown => {
                client.close().await;
                return Err("server answered Unknown during verify".into());
            }
            GetOutcome::Pieces(pieces) => {
                if pieces.is_empty() {
                    break;
                }
                let mut max_num = cursor;
                for p in pieces {
                    max_num = max_num.max(p.number);
                    fetched.insert(p.number, p.bytes);
                }
                cursor = max_num + 1;
            }
        }
    }

    // What the other device has saved and confirmed may be gone.
    let saved: std::collections::BTreeSet<u64> = match &args.saved_log {
        Some(path) => read_numbers(path)?.into_iter().collect(),
        None => Default::default(),
    };
    for &num in &args.verify_numbers {
        if saved.contains(&num) && !fetched.contains_key(&num) {
            continue;
        }
        let Some(cipher) = fetched.get(&num) else {
            client.close().await;
            return Err(format!(
                "MISSING CONFIRMED PIECE #{num} for {} (fetched {} total pieces)",
                args.sender_name,
                fetched.len()
            ));
        };
        let expected_plain = make_plaintext(&args.sender_name, &args.person_key_hex, num);
        let expected_cipher = encrypt_test_payload(&args.enc_key, num, &expected_plain);
        if cipher != &expected_cipher {
            client.close().await;
            return Err(format!("CORRUPT PIECE #{num} for {}", args.sender_name));
        }
    }

    println!(
        "VERIFY_OK {} confirmed={} fetched={}",
        args.sender_name,
        args.verify_numbers.len(),
        fetched.len()
    );
    client.close().await;
    Ok(())
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("frt-box-client: {e}");
            process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let res = rt.block_on(async move {
        match args.mode.as_str() {
            "blast" => run_blast(args).await,
            "collect" => run_collect(args).await,
            "verify" => run_verify(args).await,
            other => Err(format!(
                "unknown mode `{other}` (expected blast|collect|verify)"
            )),
        }
    });
    if let Err(e) = res {
        eprintln!("frt-box-client: {e}");
        process::exit(1);
    }
}
