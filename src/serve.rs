//! `tarpi serve`: share this machine's characters, chats, personas, lorebooks,
//! system prompts and API connections with other devices running
//! `tarpi connect`. It does not open the chat screen; it just answers requests
//! until you stop it (Ctrl+C).
//!
//! Each device keeps **one persistent TCP connection** (framing and messages:
//! see `wire`). Everything goes over it: file sync, token counts, log lines,
//! the note that a shared file changed, and a beat in both directions that
//! lets either side see at once when the other is gone. The server's token is
//! made the first time and kept in `~/.config/tarpi/serve-token`; a device
//! proves it knows it with `auth` before anything else is answered. With
//! `sync.server.serve_trust_all: true` in `config.yaml` no token is asked for at all.
//!
//! Requests (the `"op"` of a message from the device):
//!
//! | op | Does |
//! | --- | --- |
//! | `hello` | `{"proto"}`: answered even before `auth`: `{"tarpi": version, "proto": 3, "token": bool, "sync": [items]}` (does this server want a token; which kinds of files it offers — its `sync.server.items`)
//! | `auth` | `{"token"}`, or `{"proof"}` on an encrypted link (see `wire::proof`): `ok` (with the server's own `proof` on an encrypted link), or `401` and the server closes the link |
//! | `manifest` | every shared file: path, size, modification time, hash (the body is the JSON list) |
//! | `get` | `{"path"}`: the file's bytes in the body, its time in `mtime` |
//! | `put` | `{"path", "base", "mtime"}` + the bytes: write the file, but only if it still has hash `base` (empty: only if it does not exist yet); otherwise `409` |
//! | `delete` | `{"path", "base"}`: delete it, same rule |
//! | `tokenize` | `{"text", "connection"}`: token count from this machine's backend |
//! | `event` | `{"text"}` (no reply): a line about what the device just did (opened a chat, ...), printed in this machine's log |
//!
//! The server sends `{"op": "changed"}` (no reply wanted) to every
//! authenticated device when a shared file changes here or through another
//! device, so each syncs at once.
//!
//! Only the files the serving machine offers (its `sync.server.items`, see
//! `mirror::Scope`) can be reached; any other path is refused. The link is
//! plain TCP: use it on a network you trust, or with
//! `--local` through an SSH tunnel.

use crate::config;
use crate::mirror::{self, Entry, Manifest, Scanner, DEFAULT_PORT, PROTO};
use crate::wire::{self, Message};
use anyhow::{anyhow, Context, Result};
use clap::Parser;
use serde_json::json;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

#[derive(Parser, Debug)]
#[command(
    name = "tarpi serve",
    about = "Share your characters, chats and settings with other devices running `tarpi connect`",
    long_about = "Serve the data in ~/.config/tarpi (characters, chats, personas, lorebooks, \
                  system prompts and the API connections) to other devices, which \
                  keep a copy of it in step with `tarpi connect`. Nothing is drawn on the \
                  screen: the command just runs until you stop it with Ctrl+C. By default \
                  it listens on every network interface; --local limits it to this \
                  machine. Clients need the token it prints (kept in \
                  ~/.config/tarpi/serve-token), unless `serve_trust_all: true` is set under `sync.server:` in \
                  config.yaml: then anyone who can reach the port is let in. The \
                  connection is a plain, unencrypted TCP link, so only use it on a network you trust.",
    after_help = concat!(
        "EXAMPLES:\n",
        "  tarpi serve                 share on the network, port 7878\n",
        "  (sync.server.items: [chat, api, formatting, system, config, preset, command_hist] in config.yaml chooses what is shared)\n",
        "  tarpi serve --local         this machine only (e.g. behind an SSH tunnel)\n",
        "  tarpi serve -p 9000         another port\n",
        "  tarpi serve --new-token     replace the token (connected devices must be given the new one)"
    )
)]
struct ServeCli {
    /// Listen on localhost only, instead of on every network interface
    #[arg(long)]
    local: bool,

    /// Port to listen on
    #[arg(short, long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// Make a new token (the old one stops working)
    #[arg(long)]
    new_token: bool,
}

const MAX_BODY: usize = wire::MAX_FILE;

/// How long a device may be silent (it beats every 50 ms) before the server
/// lets go of it. Longer than the device's own limit: the server only has to
/// free what is dead, the device is the one that has to react quickly.
const SILENCE: Duration = Duration::from_secs(5);

struct State {
    root: PathBuf,
    token: String,
    /// `sync.server.serve_trust_all`: no token is asked for.
    trust_all: bool,
    /// `sync.server.encrypted`: the link to every device is encrypted.
    encrypted: bool,
    /// `sync.items`: the kinds of files this machine offers to connecting
    /// devices (the connecting side cannot choose more than this).
    offer: mirror::Scope,
    /// `sync.clean_api_keys`: strip API keys from synced API/embedding files.
    clean_api_keys: bool,
    /// Optional additive plugin category items offered (`x.<id>.<cat>`).
    extra_items: Vec<String>,
    scanner: std::sync::Arc<std::sync::Mutex<Scanner>>,
    /// The actor that scans on an interval and publishes digests.
    scanner_actor: mirror::ScannerActor,
    /// Root cancellation token for per-connection wire loops.
    root_token: tokio_util::sync::CancellationToken,
    /// Shared services (supervised task registry, lanes).
    services: std::sync::Arc<crate::services::Services>,
    /// Held while a file is checked and changed, so two clients cannot both
    /// pass the "still the version you saw" check.
    write_lock: tokio::sync::Mutex<()>,
    /// Changes whenever a shared file does (see `monitor`); every connected
    /// device is told at once and syncs.
    changes: tokio::sync::watch::Sender<u64>,
    /// The one shared HTTP client (for answering tokenize calls).
    http: reqwest::Client,
}

/// The token kept in `serve-token`, made first if there is none (or `renew`).
fn load_or_create_token(renew: bool) -> Result<String> {
    let path =
        config::serve_token_path().ok_or_else(|| anyhow!("no config directory on this system"))?;
    if !renew {
        if let Ok(t) = std::fs::read_to_string(&path) {
            let t = t.trim();
            if !t.is_empty() {
                return Ok(t.to_string());
            }
        }
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    std::fs::write(&path, format!("{}\n", token))
        .with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(token)
}

/// The address of this machine on the local network, if there is one (asked
/// from the routing table; nothing is sent).
fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    if ip.is_unspecified() || ip.is_loopback() {
        None
    } else {
        Some(ip.to_string())
    }
}

pub async fn run(services: std::sync::Arc<crate::services::Services>) -> Result<()> {
    // argv is `tarpi serve ...`; drop the program name so "serve" plays the
    // part of the binary name in clap's messages.
    // `tarpi s` is short for `tarpi serve`; usage texts should say the long name.
    let mut argv: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| a != "--disable-plugins" && !a.starts_with("--disable-plugins="))
        .collect();
    if let Some(first) = argv.first_mut() {
        if first == "s" {
            *first = "serve".to_string();
        }
    }
    let cli = ServeCli::parse_from(argv);
    let cfg = config::load()?;
    let sync = cfg.sync();
    let trust_all = sync.serve_trust_all;
    let encrypted = sync.encrypted;
    let clean_api_keys = sync.clean_api_keys;
    let offer = sync.offer();
    let extra_items = crate::plugins::sync::offered_extra_items(&services, sync.items.as_deref());
    let root = config::data_root().ok_or_else(|| anyhow!("no config directory on this system"))?;
    std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    // With `serve_trust_all` there is no token to make or to print.
    let token = if trust_all {
        String::new()
    } else {
        load_or_create_token(cli.new_token)?
    };

    let ip: [u8; 4] = if cli.local {
        [127, 0, 0, 1]
    } else {
        [0, 0, 0, 0]
    };
    let addr = SocketAddr::from((ip, cli.port));
    let listener = TcpListener::bind(addr).await.with_context(|| {
        format!(
            "cannot listen on {} (is another tarpi serve running?)",
            addr
        )
    })?;

    let host = if cli.local {
        Some("127.0.0.1".to_string())
    } else {
        lan_ip()
    };
    let host = host.unwrap_or_else(|| "<this machine's address>".to_string());
    let scope = if cli.local {
        "  (this machine only)"
    } else {
        ""
    };
    if trust_all {
        println!("tarpi serve  {}:{}{}  [no token]", host, cli.port, scope);
        println!();
        println!("  connect  tarpi connect");
        println!(
            "           sync:\n             server:\n               serve_url: {}:{}\n               serve_trust_all: true",
            host, cli.port
        );
        println!("  warning  anyone who can reach this port can read and change everything shared");
        if encrypted {
            println!("           (the link is encrypted, but without a token nobody can tell this server from an impostor)");
        }
    } else {
        println!("tarpi serve  {}:{}{}", host, cli.port, scope);
        println!();
        println!("  token    {}", token);
        println!("  connect  tarpi connect {}", token);
        println!(
            "           sync:\n             server:\n               serve_url: {}:{}",
            host, cli.port
        );
    }
    if encrypted {
        println!("  link     encrypted (sync.server.encrypted: true)");
    } else {
        println!("  warning  the link is NOT encrypted (sync.server.encrypted: false): use it on a network you trust");
    }
    if !clean_api_keys {
        println!(
            "  warning  sync.server.clean_api_keys is false: raw API keys in api.yaml/embeddings.yaml are shared with connecting devices"
        );
    }
    {
        let mut names: Vec<String> = offer.names().into_iter().map(str::to_string).collect();
        names.extend(extra_items.iter().cloned());
        println!("  shares   {}  (sync.server.items)", names.join(", "));
    }
    println!();
    println!("Ctrl+C to stop\n");

    let scanner = std::sync::Arc::new(std::sync::Mutex::new(Scanner::new(root.clone(), offer)));
    let scanner_actor = mirror::ScannerActor::spawn(scanner.clone(), services.clone());
    let state = Arc::new(State {
        scanner,
        scanner_actor,
        root,
        token,
        trust_all,
        encrypted,
        offer,
        clean_api_keys,
        extra_items,
        write_lock: tokio::sync::Mutex::new(()),
        changes: tokio::sync::watch::channel(0u64).0,
        http: crate::conn::build_client()?,
        root_token: tokio_util::sync::CancellationToken::new(),
        services: services.clone(),
    });
    services.spawn_service(monitor(state.clone()));

    let mut retry = tokio::time::interval(Duration::from_millis(100));
    retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let (sock, peer) = tokio::select! {
            _ = retry.tick() => {
                // Serve has no UI tick: retire finished connection/request
                // service tasks here instead of letting their handles grow
                // without bound for the life of the server.
                for err in services.poll_service_jobs() {
                    eprintln!("tarpi serve: {err}");
                }
                continue;
            }
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(_) => continue,
            },
        };
        let st = state.clone();
        services.spawn_service(async move {
            session(sock, peer, st).await;
        });
    }
}

/// Tell the watching devices when the scanner actor's digest changes:
/// a device's upload, or this machine's own tarpi ( actor owns the
/// 200 ms scan interval now; this task only forwards digest edges).
async fn monitor(st: Arc<State>) {
    let mut rx = st.scanner_actor.digest_rx();
    let mut last = 0u64;
    loop {
        if rx.changed().await.is_err() {
            break;
        }
        let d = rx.borrow().digest;
        if d != last {
            last = d;
            st.changes.send_replace(d);
        }
    }
}

/// One device, from its greeting to its goodbye.
async fn session(mut sock: TcpStream, peer: SocketAddr, st: Arc<State>) {
    let link = match wire::server_handshake(&mut sock, st.encrypted).await {
        Ok(link) => link,
        Err(refusal) => {
            // Said in the log, so whoever runs this machine can see why a
            // device cannot connect (a peer that just left says nothing).
            if let Some(line) = refusal.describe() {
                println!("{}  {}  {}", stamp(), peer.ip(), line);
            }
            return;
        }
    };
    // On an encrypted link the token is proved, not sent (see `wire::proof`).
    let binding = link.binding();
    let mut wire_tasks = tokio::task::JoinSet::new();
    let (tx, mut inbox) = wire::start(
        &mut wire_tasks,
        st.root_token.child_token(),
        sock,
        SILENCE,
        link,
    );
    let mut authed = st.trust_all;
    let mut since: Option<std::time::Instant> = None;
    let mut changes = st.changes.subscribe();
    // The state at the start is what the device is about to sync to.
    changes.borrow_and_update();
    if authed {
        println!("{}  {}  connected", stamp(), peer.ip());
        since = Some(std::time::Instant::now());
    }
    loop {
        tokio::select! {
            m = inbox.recv() => {
                let Some(m) = m else {
                    break;
                };
                let op = m.op().to_string();
                match op.as_str() {
                    // Always answered, so the device learns whether a token is wanted.
                    "hello" => {
                        // What this machine offers (its `sync.server.items`): the
                        // connecting device syncs exactly this and cannot
                        // ask for more.
                        tx.send_async(Message::ok(
                            m.id,
                            {
                                let mut hello = json!({ "tarpi": env!("CARGO_PKG_VERSION"), "proto": PROTO, "token": !st.trust_all, "sync": st.offer.names(), "clean_api_keys": st.clean_api_keys });
                                if !st.extra_items.is_empty() {
                                    hello["extra_items"] = json!(st.extra_items);
                                }
                                hello
                            },
                        ))
                        .await;
                    }
                    "auth" => {
                        let known = match &binding {
                            Some(b) => token_ok(&wire::proof(&st.token, b, "client"), m.str("proof")),
                            None => token_ok(&st.token, m.str("token")),
                        };
                        if authed || known {
                            if !authed {
                                authed = true;
                                println!("{}  {}  connected", stamp(), peer.ip());
                                since = Some(std::time::Instant::now());
                            }
                            // The device checks that this server knows the token too.
                            let extra = match &binding {
                                Some(b) if !st.trust_all => json!({ "proof": wire::proof(&st.token, b, "server") }),
                                _ => json!({}),
                            };
                            tx.send_async(Message::ok(m.id, extra)).await;
                        } else {
                            println!("{}  {}  refused: missing or wrong token", stamp(), peer.ip());
                            tx.send_async(Message::fail(m.id, 401, "missing or wrong token")).await;
                            tx.close(Duration::from_millis(500)).await;
                            break;
                        }
                    }
                    _ if !authed => {
                        println!("{}  {}  refused: missing or wrong token", stamp(), peer.ip());
                        tx.send_async(Message::fail(m.id, 401, "missing or wrong token")).await;
                        tx.close(Duration::from_millis(500)).await;
                        break;
                    }
                    _ => {
                        // Answered apart from the loop, so a slow request
                        // (a token count) does not hold up the others.
                        let (st2, tx2) = (st.clone(), tx.clone());
                        let svc = st2.services.clone();
                        svc.spawn_service(async move {
                            if let Some(r) = route(&st2, m, peer).await {
                                tx2.send_async(r).await;
                            }
                        });
                    }
                }
            }
            // A shared file changed: sync now.
            c = changes.changed(), if authed => {
                if c.is_err() || !tx.send_async(Message::new(0, json!({ "op": "changed" }), Vec::new())).await {
                    break;
                }
            }
        }
    }
    if let Some(since) = since {
        println!(
            "{}  {}  disconnected after {}",
            stamp(),
            peer.ip(),
            how_long(since.elapsed())
        );
    }
}

/// Compare without stopping at the first difference.
fn token_ok(want: &str, got: Option<&str>) -> bool {
    let Some(got) = got else {
        return false;
    };
    let (a, b) = (want.as_bytes(), got.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `5s`, `3m 04s`, `1h 02m`.
fn how_long(d: Duration) -> String {
    let t = d.as_secs();
    if t < 60 {
        format!("{}s", t)
    } else if t < 3600 {
        format!("{}m {:02}s", t / 60, t % 60)
    } else {
        format!("{}h {:02}m", t / 3600, (t % 3600) / 60)
    }
}

/// What a device says it did, made safe to print: no control characters
/// (nobody can move the cursor of this terminal), at most 300 characters.
fn clean_event(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// `event`: print a line about what a `tarpi connect` device did.
fn event(m: &Message, peer: SocketAddr) {
    let Some(text) = m.str("text") else {
        return;
    };
    let text = clean_event(text);
    if !text.is_empty() {
        println!("{}  {}  {}", stamp(), peer.ip(), text);
    }
}

fn stamp() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// Count `text` with this machine's own backend, for a `tarpi connect` device
/// that cannot reach it. The connection is the named one, else the active one.
async fn tokenize(st: &State, m: &Message) -> Message {
    let Some(text) = m.str("text") else {
        return Message::fail(m.id, 400, "missing text");
    };
    let name = m.str("connection").unwrap_or("");
    let store = match crate::conn::Store::load() {
        Ok(s) => s,
        Err(e) => return Message::fail(m.id, 500, format!("{:#}", e)),
    };
    let conn = store
        .connections
        .iter()
        .find(|c| !name.is_empty() && c.name == name)
        .cloned()
        .or_else(|| store.active_connection());
    let Some(conn) = conn else {
        return Message::fail(m.id, 409, "this server has no API connection");
    };
    match crate::conn::count_tokens(&st.http, &conn, text).await {
        Ok(n) => Message::ok(m.id, json!({ "tokens": n })),
        Err(e) => Message::fail(m.id, 502, format!("{:#}", e)),
    }
}

/// The answer to one request of an authenticated device (`None`: a note that
/// wants none).
async fn route(st: &Arc<State>, m: Message, peer: SocketAddr) -> Option<Message> {
    let id = m.id;
    if id != 0 && m.op() != "event" {
        match crate::plugins::hooks::headless_hook(
            &st.services,
            "serve.request.before",
            json!({"op": m.op(), "id": id, "path": m.str("path")}),
            true,
        ) {
            tarpi_plugin_protocol::HookOutcome::Cancel { reason } => {
                return Some(Message::fail(id, 403, reason));
            }
            _ => {}
        }
    }
    let reply = match m.op() {
        "event" => {
            event(&m, peer);
            return None;
        }
        // Anything else without a number cannot be answered.
        _ if id == 0 => return None,
        "manifest" => manifest(st, id).await,
        "tokenize" => tokenize(st, &m).await,
        "get" => get_file(st, &m),
        "put" => put_file(st, &m, peer).await,
        "delete" => delete_file(st, &m, peer).await,
        other => Message::fail(id, 404, format!("unknown operation {}", other)),
    };
    if id != 0 && m.op() != "event" {
        let _ = crate::plugins::hooks::headless_hook(
            &st.services,
            "serve.request.after",
            json!({"op": m.op(), "id": id, "ok": !reply.body.is_empty()}),
            true,
        );
    }
    Some(reply)
}

async fn manifest(st: &Arc<State>, id: u32) -> Message {
    let st2 = st.clone();
    let scanned = tokio::task::spawn_blocking(move || {
        let mut scanner = st2.scanner.lock().unwrap_or_else(|e| e.into_inner());
        let mut files = scanner.scan();
        let mut unreadable = scanner.unreadable();
        let clean_api_keys = st2.clean_api_keys;
        let mut kept = Vec::new();
        for mut e in files {
            if mirror::is_sync_cleaned_file(&e.path, clean_api_keys) {
                match std::fs::read(mirror::to_fs(&st2.root, &e.path)) {
                    Ok(raw) => {
                        let cleaned = mirror::clean_sync_bytes(&e.path, &raw, clean_api_keys);
                        e.hash = mirror::hash_bytes(&cleaned);
                        e.size = cleaned.len() as u64;
                        kept.push(e);
                    }
                    Err(_) => unreadable.push(e.path),
                }
            } else {
                kept.push(e);
            }
        }
        files = kept;
        (files, unreadable)
    })
    .await;
    match scanned {
        Ok((files, unreadable)) => {
            // What could not be read is told too: a file missing from the list
            // for that reason is not a file that was deleted here. Only what
            // this machine offers (`sync.server.items`) is listed at all.
            let mut files: Vec<Entry> = files
                .into_iter()
                .filter(|e| st.offer.includes(&e.path))
                .collect();
            let mut unreadable: Vec<String> = unreadable
                .into_iter()
                .filter(|u| st.offer.includes(u))
                .collect();
            if !st.extra_items.is_empty() {
                let (extra, extra_bad) = crate::plugins::sync::server_category_entries(
                    &st.services,
                    &st.extra_items,
                    st.clean_api_keys,
                );
                files.extend(extra);
                unreadable.extend(extra_bad);
            }
            Message::ok(id, json!({}))
                .with_body(serde_json::to_vec(&Manifest { files, unreadable }).unwrap_or_default())
        }
        Err(_) => Message::fail(id, 500, "scan failed"),
    }
}

/// The `path` of a request, if it names a file this machine offers
/// (`sync.server.items`): the connecting side cannot reach anything else, even
/// a path that could be shared in principle.
fn shared_path(m: &Message, offer: mirror::Scope) -> std::result::Result<String, Message> {
    match m.str("path") {
        Some(p) if mirror::valid_path(p) && offer.includes(p) => Ok(p.to_string()),
        _ => Err(Message::fail(m.id, 400, "not a shared file")),
    }
}

fn server_path(st: &State, m: &Message) -> std::result::Result<(String, bool), Message> {
    let Some(p) = m.str("path") else {
        return Err(Message::fail(m.id, 400, "not a shared file"));
    };
    if crate::plugins::sync::parse_category_path(p).is_some() {
        if crate::plugins::sync::category_path_allowed(p, &st.extra_items) {
            return Ok((p.to_string(), true));
        }
        return Err(Message::fail(m.id, 400, "not a shared file"));
    }
    shared_path(m, st.offer).map(|p| (p, false))
}

fn get_file(st: &Arc<State>, m: &Message) -> Message {
    let (rel, is_cat) = match server_path(st, m) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if is_cat {
        match crate::plugins::sync::server_category_read(&st.services, &rel, st.clean_api_keys) {
            Ok(Some((bytes, mtime))) => {
                if bytes.len() > MAX_BODY {
                    return Message::fail(m.id, 413, "file too large");
                }
                return Message::ok(m.id, json!({ "mtime": mtime })).with_body(bytes);
            }
            Ok(None) => return Message::fail(m.id, 404, "no such file"),
            Err(e) => return Message::fail(m.id, 500, e),
        }
    }
    let path = mirror::to_fs(&st.root, &rel);
    let Ok(mut bytes) = std::fs::read(&path) else {
        return Message::fail(m.id, 404, "no such file");
    };
    if mirror::is_sync_cleaned_file(&rel, st.clean_api_keys) {
        bytes = mirror::clean_sync_bytes(&rel, &bytes, st.clean_api_keys);
    }
    if bytes.len() > MAX_BODY {
        return Message::fail(m.id, 413, "file too large");
    }
    let mtime = std::fs::metadata(&path)
        .map(|meta| mirror::mtime_ms(&meta))
        .unwrap_or(0);
    Message::ok(m.id, json!({ "mtime": mtime })).with_body(bytes)
}

/// The hash of a file as shared, after any sync-view cleaning.
fn shared_hash(path: &std::path::Path, rel: &str, clean: bool) -> Option<String> {
    let raw = std::fs::read(path).ok()?;
    let bytes = if mirror::is_sync_cleaned_file(rel, clean) {
        mirror::clean_sync_bytes(rel, &raw, clean)
    } else {
        raw
    };
    Some(mirror::hash_bytes(&bytes))
}

/// `base` of a request: `None` means "the file must not exist".
fn base_of(m: &Message) -> Option<&str> {
    m.str("base").filter(|s| !s.is_empty())
}

/// A refused write or delete: the file is not the version the device saw.
fn changed(id: u32, now: Option<String>) -> Message {
    let mut r = Message::fail(id, 409, "changed");
    r.head["hash"] = json!(now);
    r
}

async fn put_file(st: &Arc<State>, m: &Message, peer: SocketAddr) -> Message {
    let (rel, is_cat) = match server_path(st, m) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if m.body.len() > MAX_BODY {
        return Message::fail(m.id, 413, "file too large");
    }
    let mtime: Option<u64> = m.head.get("mtime").and_then(|v| v.as_u64());
    let _guard = st.write_lock.lock().await;
    if is_cat {
        let now = crate::plugins::sync::server_category_hash(&st.services, &rel, st.clean_api_keys);
        if now.as_deref() != base_of(m) {
            return changed(m.id, now);
        }
        let incoming = crate::plugins::sync::clean_category_bytes(&st.services, &rel, &m.body);
        if let Err(e) = crate::plugins::sync::server_category_write(
            &st.services,
            &rel,
            &m.body,
            st.clean_api_keys,
        ) {
            return Message::fail(m.id, 500, e);
        }
        let verb = if now.is_none() { "added" } else { "updated" };
        println!("{}  {}  {} {} (uploaded)", stamp(), peer.ip(), verb, rel);
        return Message::ok(
            m.id,
            json!({ "hash": mirror::hash_bytes(&incoming), "mtime": mtime }),
        );
    }
    let path = mirror::to_fs(&st.root, &rel);
    let now = shared_hash(&path, &rel, st.clean_api_keys);
    if now.as_deref() != base_of(m) {
        println!(
            "{}  {}  refused {}: it changed here in the meantime",
            stamp(),
            peer.ip(),
            mirror::describe(&rel)
        );
        return changed(m.id, now);
    }
    let cleaned = mirror::is_sync_cleaned_file(&rel, st.clean_api_keys);
    let incoming = if cleaned {
        mirror::clean_sync_bytes(&rel, &m.body, st.clean_api_keys)
    } else {
        m.body.clone()
    };
    let stored = if cleaned {
        let existing = std::fs::read(&path).ok();
        mirror::merge_sync_bytes(&rel, existing.as_deref(), &incoming, st.clean_api_keys)
    } else {
        incoming.clone()
    };
    {
        let p = path.clone();
        let body = stored;
        if let Err(e) = tokio::task::spawn_blocking(move || mirror::write_atomic(&p, &body, mtime))
            .await
            .map_err(|e| anyhow!(e))
            .and_then(|r| r.map_err(|e| anyhow!(e)))
        {
            return Message::fail(m.id, 500, format!("{e:#}"));
        }
    }
    st.scanner_actor.request_scan();
    let verb = if now.is_none() { "added" } else { "updated" };
    println!(
        "{}  {}  {} {} (uploaded)",
        stamp(),
        peer.ip(),
        verb,
        mirror::describe(&rel)
    );
    Message::ok(
        m.id,
        json!({ "hash": mirror::hash_bytes(&incoming), "mtime": mtime }),
    )
}

async fn delete_file(st: &Arc<State>, m: &Message, peer: SocketAddr) -> Message {
    let (rel, is_cat) = match server_path(st, m) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let _guard = st.write_lock.lock().await;
    if is_cat {
        let now = crate::plugins::sync::server_category_hash(&st.services, &rel, st.clean_api_keys);
        let Some(now) = now else {
            return Message::ok(m.id, json!({ "deleted": false }));
        };
        if Some(now.as_str()) != base_of(m) {
            return changed(m.id, Some(now));
        }
        match crate::plugins::sync::server_category_delete(&st.services, &rel) {
            Ok(deleted) => {
                if deleted {
                    println!("{}  {}  deleted {}", stamp(), peer.ip(), rel);
                }
                return Message::ok(m.id, json!({ "deleted": deleted }));
            }
            Err(e) => return Message::fail(m.id, 500, e),
        }
    }
    let path = mirror::to_fs(&st.root, &rel);
    let Some(now) = shared_hash(&path, &rel, st.clean_api_keys) else {
        return Message::ok(m.id, json!({ "deleted": false }));
    };
    if Some(now.as_str()) != base_of(m) {
        return changed(m.id, Some(now));
    }
    {
        let p = path.clone();
        match tokio::task::spawn_blocking(move || std::fs::remove_file(&p)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Message::fail(m.id, 500, format!("{e}")),
            Err(e) => return Message::fail(m.id, 500, format!("{e}")),
        }
    }
    st.scanner_actor.request_scan();
    println!(
        "{}  {}  deleted {}",
        stamp(),
        peer.ip(),
        mirror::describe(&rel)
    );
    Message::ok(m.id, json!({ "deleted": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        assert_eq!(how_long(Duration::from_secs(5)), "5s");
        assert_eq!(how_long(Duration::from_secs(184)), "3m 04s");
        assert_eq!(how_long(Duration::from_secs(3720)), "1h 02m");
    }

    #[test]
    fn events_lose_control_characters_and_length() {
        assert_eq!(clean_event("opened\x1b[2J chat\n"), "opened[2J chat");
        assert_eq!(clean_event(&"a".repeat(500)).chars().count(), 300);
    }

    #[test]
    fn only_offered_files_are_shared() {
        // The serving machine offers chat and api only: formatting and
        // config are shareable in principle, but not offered, so a device
        // cannot fetch, push or delete them.
        let offer = mirror::Scope::parse(&["chat".into(), "api".into()]).unwrap();
        let at = |path: &str| Message::new(1, json!({ "path": path }), Vec::new());
        assert!(shared_path(&at("chats/Tarpi/Tarpi01.jsonl"), offer).is_ok());
        assert!(shared_path(&at("api.yaml"), offer).is_ok());
        assert!(shared_path(&at("formatting.yaml"), offer).is_err());
        assert!(shared_path(&at("config.yaml"), offer).is_err());
        assert!(shared_path(&at("embeddings.yaml"), offer).is_err());
        let system = mirror::Scope::parse(&["system".into()]).unwrap();
        assert!(shared_path(&at("embeddings.yaml"), system).is_ok());
        assert!(shared_path(&at("command_history"), offer).is_err());
        let hist = mirror::Scope::parse(&["command_hist".into()]).unwrap();
        assert!(shared_path(&at("command_history"), hist).is_ok());
        assert!(shared_path(&at("../etc/passwd"), offer).is_err());
    }

    #[test]
    fn tokens_are_compared_whole() {
        assert!(token_ok("abc", Some("abc")));
        assert!(!token_ok("abc", Some("abd")));
        assert!(!token_ok("abc", Some("ab")));
        assert!(!token_ok("abc", None));
    }
}
