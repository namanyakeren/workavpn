use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::mgmt::{self, Event};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    V2,
    V3,
}

impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Engine::V2 => "OpenVPN 2 (openvpn)",
            Engine::V3 => "OpenVPN 3 (openvpn3)",
        }
    }
}

/// Engine yang terpasang di mesin, openvpn3 diprioritaskan.
pub fn available_engines() -> Vec<Engine> {
    let mut out = Vec::new();
    if find_bin("openvpn3").is_some() {
        out.push(Engine::V3);
    }
    if find_bin("openvpn").is_some() {
        out.push(Engine::V2);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Disconnected,
    Connecting,
    Connected,
    Stopping,
    Error,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Disconnected => "Terputus",
            Status::Connecting => "Menghubungkan",
            Status::Connected => "Terhubung",
            Status::Stopping => "Menghentikan",
            Status::Error => "Error",
        }
    }
}

struct Shared {
    status: Status,
    bytes_in: u64,
    bytes_out: u64,
    since: Option<Instant>,
    auth: Option<String>,
    config: Option<Target>,
    error: Option<String>,
    log: Vec<String>,
    stopping: bool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            status: Status::Disconnected,
            bytes_in: 0,
            bytes_out: 0,
            since: None,
            auth: None,
            config: None,
            error: None,
            log: Vec::new(),
            stopping: false,
        }
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub status: Status,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub since: Option<Instant>,
    pub auth: Option<String>,
    pub config: Option<Target>,
    pub error: Option<String>,
    pub log: Vec<String>,
}

pub struct Vpn {
    shared: Arc<Mutex<Shared>>,
    engine: Engine,
    // OpenVPN 2
    mgmt: Arc<Mutex<Option<TcpStream>>>,
    // OpenVPN 3
    v3_session: Arc<Mutex<Option<String>>>,
    v3_stdin: Option<ChildStdin>,
    v3_out: Option<thread::JoinHandle<()>>,
    v3_poller: bool,
    // Keduanya
    child: Option<Child>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// File .ovpn/.conf di disk.
    File(PathBuf),
    /// Profil di config manager openvpn3.
    Profile(String),
}

impl Target {
    pub fn label(&self) -> String {
        match self {
            Target::File(p) => p.display().to_string(),
            Target::Profile(name) => format!("{name} (profil)"),
        }
    }
}

impl Vpn {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared::default())),
            engine: Engine::V2,
            mgmt: Arc::new(Mutex::new(None)),
            v3_session: Arc::new(Mutex::new(None)),
            v3_stdin: None,
            v3_out: None,
            v3_poller: false,
            child: None,
        }
    }

    pub fn start(&mut self, target: &Target, engine: Engine, ctx: egui::Context) {
        self.stop();
        self.engine = engine;
        self.v3_poller = false;
        *self.v3_session.lock().unwrap() = None;

        {
            let mut s = self.shared.lock().unwrap();
            s.status = Status::Connecting;
            s.bytes_in = 0;
            s.bytes_out = 0;
            s.since = Some(Instant::now());
            s.auth = None;
            s.error = None;
            s.log.clear();
            s.config = Some(target.clone());
            s.stopping = false;
        }

        match engine {
            Engine::V2 => self.start_v2(target, ctx),
            Engine::V3 => self.start_v3(target, ctx),
        }
    }

    fn start_v2(&mut self, target: &Target, ctx: egui::Context) {
        let Target::File(config) = target else {
            self.set_error("Engine OpenVPN 2 hanya bisa memakai file .ovpn, bukan profil.");
            return;
        };
        let Some(bin) = find_bin("openvpn") else {
            self.set_error("OpenVPN tidak ditemukan. Install paket openvpn lebih dulu.");
            return;
        };
        let Some(port) = free_port() else {
            self.set_error("Gagal mengalokasikan port management.");
            return;
        };
        *self.mgmt.lock().unwrap() = None;

        let spawned = Command::new("pkexec")
            .arg(&bin)
            .arg("--config")
            .arg(config)
            .arg("--management")
            .arg("127.0.0.1")
            .arg(port.to_string())
            .arg("--management-query-passwords")
            .arg("--verb")
            .arg("3")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();

        match spawned {
            Ok(mut c) => {
                if let Some(out) = c.stdout.take() {
                    pipe_lines(out, self.shared.clone(), ctx.clone());
                }
                if let Some(err) = c.stderr.take() {
                    pipe_lines(err, self.shared.clone(), ctx.clone());
                }
                self.child = Some(c);

                let shared = self.shared.clone();
                let slot = self.mgmt.clone();
                thread::spawn(move || manage_v2(port, shared, slot, ctx));
            }
            Err(e) => self.set_error(&format!("Gagal menjalankan pkexec: {e}")),
        }
    }

    fn start_v3(&mut self, target: &Target, ctx: egui::Context) {
        let Some(bin) = find_bin("openvpn3") else {
            self.set_error("openvpn3 tidak ditemukan.");
            return;
        };
        // Argumen `--config`: path file atau nama profil di config manager.
        let (arg, interactive) = match target {
            Target::File(path) => {
                let path = path.canonicalize().unwrap_or_else(|_| path.clone());
                let interactive = needs_credentials(&path);
                (path.to_string_lossy().to_string(), interactive)
            }
            Target::Profile(name) => (name.clone(), profile_needs_credentials(&bin, name)),
        };

        // Jangan buka tunnel kedua untuk konfigurasi yang sudah tersambung:
        // dua sesi ke server yang sama berebut subnet dan rute yang sama.
        if let Some(session) = v3_open_session(&bin, &arg) {
            *self.v3_session.lock().unwrap() = Some(session.clone());
            {
                let mut s = self.shared.lock().unwrap();
                s.status = Status::Connecting;
                s.since = None;
                push_log(
                    &mut s,
                    "Sesi OpenVPN3 untuk konfigurasi ini sudah berjalan; memakainya ulang.".into(),
                );
            }
            self.spawn_v3_poller();
            return;
        }

        if interactive {
            let mut s = self.shared.lock().unwrap();
            s.auth = Some("Auth".into());
            s.log.push("openvpn3 menunggu username/password.".into());
        }

        let mut cmd = Command::new(bin);
        cmd.arg("session-start")
            .arg("--config")
            .arg(&arg)
            .arg("--background")
            .stdin(if interactive {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Target::File(path) = target {
            cmd.current_dir(path.parent().unwrap_or_else(|| Path::new(".")));
        }
        let spawned = cmd.spawn();

        match spawned {
            Ok(mut c) => {
                if interactive {
                    self.v3_stdin = c.stdin.take();
                }
                if let Some(out) = c.stdout.take() {
                    self.v3_out = Some(v3_output(
                        out,
                        self.shared.clone(),
                        self.v3_session.clone(),
                        ctx.clone(),
                    ));
                }
                if let Some(err) = c.stderr.take() {
                    pipe_lines(err, self.shared.clone(), ctx.clone());
                }
                self.child = Some(c);
            }
            Err(e) => self.set_error(&format!("Gagal menjalankan openvpn3: {e}")),
        }
    }

    pub fn send_auth(&mut self, kind: &str, user: &str, pass: &str) {
        if self.engine == Engine::V3 {
            if let Some(stdin) = self.v3_stdin.as_mut() {
                let data = if kind == "Auth" {
                    format!("{user}\n{pass}\n")
                } else {
                    format!("{pass}\n")
                };
                let _ = stdin.write_all(data.as_bytes());
                let _ = stdin.flush();
            }
            if let Ok(mut s) = self.shared.lock() {
                s.auth = None;
            }
            return;
        }

        if kind == "Auth" {
            self.send(&format!(
                "username {} {}",
                mgmt::quote(kind),
                mgmt::quote(user)
            ));
        }
        self.send(&format!(
            "password {} {}",
            mgmt::quote(kind),
            mgmt::quote(pass)
        ));
        if let Ok(mut s) = self.shared.lock() {
            s.auth = None;
        }
    }

    pub fn stop(&mut self) {
        match self.engine {
            Engine::V2 => self.stop_v2(),
            Engine::V3 => self.stop_v3(),
        }
    }

    fn stop_v2(&mut self) {
        {
            let mut s = self.shared.lock().unwrap();
            if s.status == Status::Disconnected && self.child.is_none() {
                return;
            }
            s.stopping = true;
            s.status = Status::Stopping;
            s.auth = None;
        }

        self.send("signal SIGTERM");
        if let Some(child) = self.child.as_ref() {
            // pkexec meng-exec openvpn, jadi pid sama; SIGTERM memicu cleanup route.
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        }

        if let Some(mut child) = self.child.take() {
            let mut exited = false;
            for _ in 0..30 {
                if let Ok(Some(_)) = child.try_wait() {
                    exited = true;
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            if !exited {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        *self.mgmt.lock().unwrap() = None;

        let mut s = self.shared.lock().unwrap();
        s.status = Status::Disconnected;
        s.stopping = false;
        s.since = None;
        s.auth = None;
    }

    fn stop_v3(&mut self) {
        let session = self.v3_session.lock().unwrap().clone();
        if self.shared.lock().unwrap().status == Status::Disconnected
            && self.child.is_none()
            && session.is_none()
        {
            return;
        }

        {
            let mut s = self.shared.lock().unwrap();
            s.stopping = true;
            s.status = Status::Stopping;
            s.auth = None;
        }

        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.v3_stdin = None;
        if let Some(handle) = self.v3_out.take() {
            let _ = handle.join();
        }

        if let Some(bin) = find_bin("openvpn3") {
            let mut cmd = Command::new(bin);
            match &session {
                Some(path) => {
                    cmd.args(["session-manage", "--session-path", path, "--disconnect"]);
                }
                None => {
                    if let Some(cfg) = self.shared.lock().unwrap().config.clone() {
                        let arg = match cfg {
                            Target::File(p) => p.to_string_lossy().to_string(),
                            Target::Profile(name) => name,
                        };
                        cmd.arg("session-manage").arg("--config").arg(arg);
                        cmd.arg("--disconnect");
                    }
                }
            }
            let _ = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
        *self.v3_session.lock().unwrap() = None;
        self.v3_poller = false;

        let mut s = self.shared.lock().unwrap();
        s.status = Status::Disconnected;
        s.stopping = false;
        s.since = None;
        s.auth = None;
    }

    /// Kirim perintah ke management interface OpenVPN 2.
    pub fn send(&self, cmd: &str) -> bool {
        let mut slot = self.mgmt.lock().unwrap();
        let Some(stream) = slot.as_mut() else {
            return false;
        };
        let ok = stream
            .write_all(format!("{cmd}\n").as_bytes())
            .and_then(|_| stream.flush())
            .is_ok();
        if !ok {
            *slot = None;
        }
        ok
    }

    pub fn poll(&mut self) {
        match self.engine {
            Engine::V2 => self.poll_v2(),
            Engine::V3 => self.poll_v3(),
        }
    }

    fn poll_v2(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        if let Ok(Some(status)) = child.try_wait() {
            self.child = None;
            let mut s = self.shared.lock().unwrap();
            if s.status != Status::Disconnected {
                s.status = if status.success() {
                    Status::Disconnected
                } else {
                    Status::Error
                };
                if !status.success() && s.error.is_none() {
                    s.error = Some(format!("OpenVPN berhenti ({status})."));
                }
            }
            s.since = None;
        }
    }

    fn poll_v3(&mut self) {
        let Some(child) = self.child.as_mut() else {
            if !self.v3_poller && self.v3_session.lock().unwrap().is_some() {
                self.spawn_v3_poller();
            }
            return;
        };
        if let Ok(Some(status)) = child.try_wait() {
            self.child = None;
            self.v3_stdin = None;
            if let Some(handle) = self.v3_out.take() {
                let _ = handle.join();
            }
            if self.shared.lock().unwrap().stopping {
                return;
            }
            let session = self.v3_session.lock().unwrap().clone();
            match session {
                Some(_) => {
                    let mut s = self.shared.lock().unwrap();
                    if s.status != Status::Connected {
                        s.status = Status::Connecting;
                    }
                    drop(s);
                    self.spawn_v3_poller();
                }
                None => {
                    let mut s = self.shared.lock().unwrap();
                    if s.status != Status::Error {
                        s.status = Status::Error;
                        s.error = Some(if status.success() {
                            "openvpn3 tidak memulai sesi.".into()
                        } else {
                            format!("openvpn3 berhenti ({status}).")
                        });
                    }
                    s.since = None;
                }
            }
        }
    }

    fn spawn_v3_poller(&mut self) {
        if self.v3_poller {
            return;
        }
        let Some(bin) = find_bin("openvpn3") else {
            return;
        };
        self.v3_poller = true;
        let shared = self.shared.clone();
        let session = self.v3_session.clone();

        thread::spawn(move || loop {
            let Some(path) = session.lock().unwrap().clone() else {
                break;
            };
            if shared.lock().unwrap().stopping {
                break;
            }

            match v3_remote_status(&bin, &path) {
                V3Lookup::Missing => {
                    let mut s = shared.lock().unwrap();
                    s.status = Status::Disconnected;
                    s.since = None;
                    if !s.stopping && s.error.is_none() {
                        s.error = Some("Sesi OpenVPN3 berakhir.".into());
                    }
                    drop(s);
                    *session.lock().unwrap() = None;
                    break;
                }
                V3Lookup::Status(status) => {
                    let mapped = map_v3_status(status.as_deref());
                    let mut s = shared.lock().unwrap();
                    s.status = mapped;
                    if mapped == Status::Connected {
                        if s.since.is_none() {
                            s.since = Some(Instant::now());
                        }
                    } else if mapped == Status::Disconnected {
                        s.since = None;
                    }
                    if mapped == Status::Error && s.error.is_none() {
                        s.error = Some(format!(
                            "Status: {}",
                            status.unwrap_or_else(|| "gagal".into())
                        ));
                    }
                    drop(s);
                    if mapped == Status::Disconnected {
                        *session.lock().unwrap() = None;
                        break;
                    }
                }
            }

            if let Some((rx, tx)) = v3_stats(&bin, &path) {
                let mut s = shared.lock().unwrap();
                s.bytes_in = rx;
                s.bytes_out = tx;
            }
            thread::sleep(Duration::from_secs(1));
        });
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = self.shared.lock().unwrap();
        Snapshot {
            status: s.status,
            bytes_in: s.bytes_in,
            bytes_out: s.bytes_out,
            since: s.since,
            auth: s.auth.clone(),
            config: s.config.clone(),
            error: s.error.clone(),
            log: s.log.clone(),
        }
    }

    fn set_error(&self, msg: &str) {
        let mut s = self.shared.lock().unwrap();
        s.status = Status::Error;
        s.error = Some(msg.to_string());
    }
}

impl Drop for Vpn {
    fn drop(&mut self) {
        self.stop();
    }
}

fn manage_v2(
    port: u16,
    shared: Arc<Mutex<Shared>>,
    slot: Arc<Mutex<Option<TcpStream>>>,
    ctx: egui::Context,
) {
    let mut stream = None;
    for _ in 0..100 {
        if let Ok(s) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
            stream = Some(s);
            break;
        }
        {
            let s = shared.lock().unwrap();
            if s.stopping || s.status == Status::Disconnected {
                return;
            }
        }
        thread::sleep(Duration::from_millis(100));
    }

    let Some(stream) = stream else {
        let mut s = shared.lock().unwrap();
        if !s.stopping && s.status != Status::Disconnected && s.error.is_none() {
            s.status = Status::Error;
            s.error = Some("Interface management OpenVPN tidak merespons.".into());
        }
        return;
    };

    let Ok(reader) = stream.try_clone() else {
        return;
    };
    let mut writer = stream;
    let _ = writer.write_all(b"state on\nbytecount 1\nlog on all\n");
    let _ = writer.flush();
    *slot.lock().unwrap() = Some(writer);

    for line in BufReader::new(reader).lines().map_while(Result::ok) {
        handle_v2(&line, &shared);
    }

    *slot.lock().unwrap() = None;
    let mut s = shared.lock().unwrap();
    if !s.stopping && s.status != Status::Disconnected && s.error.is_none() {
        s.status = Status::Error;
        s.error = Some("Interface management OpenVPN terputus.".into());
    }
    drop(s);
    ctx.request_repaint();
}

fn handle_v2(line: &str, shared: &Arc<Mutex<Shared>>) {
    let event = mgmt::parse_line(line);
    let mut s = shared.lock().unwrap();
    match event {
        Event::State { name } => match name.as_str() {
            "CONNECTED" => {
                s.status = Status::Connected;
                s.auth = None;
                if s.since.is_none() {
                    s.since = Some(Instant::now());
                }
            }
            "DISCONNECTED" | "EXITING" => {
                s.status = Status::Disconnected;
                s.since = None;
            }
            _ => {
                if !s.stopping {
                    s.status = Status::Connecting;
                }
            }
        },
        Event::Bytecount { rx, tx } => {
            s.bytes_in = rx;
            s.bytes_out = tx;
        }
        Event::PasswordNeed(kind) => {
            s.status = Status::Connecting;
            s.auth = Some(kind);
        }
        Event::PasswordFailed(kind) => {
            s.auth = None;
            s.error = Some(format!("Autentikasi gagal ({kind})."));
        }
        Event::Log(text) => push_log(&mut s, text),
        Event::Fatal(text) => {
            s.error = Some(text);
            s.status = Status::Error;
        }
        Event::None => {}
    }
}

fn push_log(s: &mut Shared, line: String) {
    s.log.push(line);
    if s.log.len() > 400 {
        s.log.drain(..s.log.len() - 400);
    }
}

fn pipe_lines<R: Read + Send + 'static>(reader: R, shared: Arc<Mutex<Shared>>, ctx: egui::Context) {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            push_log(&mut shared.lock().unwrap(), line);
        }
        ctx.request_repaint();
    });
}

fn v3_output<R: Read + Send + 'static>(
    reader: R,
    shared: Arc<Mutex<Shared>>,
    session: Arc<Mutex<Option<String>>>,
    ctx: egui::Context,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if let Some(path) = line.strip_prefix("Session path:") {
                *session.lock().unwrap() = Some(path.trim().to_string());
            }
            if !line.trim().is_empty() {
                push_log(&mut shared.lock().unwrap(), line);
            }
        }
        ctx.request_repaint();
    })
}

enum V3Lookup {
    Missing,
    Status(Option<String>),
}

/// Path sesi openvpn3 yang sudah berjalan untuk konfigurasi ini
/// (argumen `--config`: path file atau nama profil).
fn v3_open_session(bin: &Path, config: &str) -> Option<String> {
    let out = Command::new(bin).arg("sessions-list").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    find_v3_session(&text, config).map(str::to_string)
}

/// Nama profil yang terdaftar di config manager openvpn3.
pub fn v3_profiles() -> Vec<String> {
    let Some(bin) = find_bin("openvpn3") else {
        return Vec::new();
    };
    let Ok(out) = Command::new(bin).args(["configs-list", "--json"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    json_strings(&String::from_utf8_lossy(&out.stdout), "name")
}

/// Cari path sesi dengan "Config name" tertentu di output `openvpn3 sessions-list`.
/// openvpn3 menambahkan sufiks "  (Config not available)" pada profil dari file.
fn find_v3_session<'a>(text: &'a str, config: &str) -> Option<&'a str> {
    let mut path: Option<&str> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(p) = line.strip_prefix("Path:") {
            path = Some(p.trim());
        } else if let Some(name) = line.strip_prefix("Config name:") {
            let name = name.split(" (Config").next().unwrap_or(name).trim();
            if name == config {
                return path;
            }
        }
    }
    None
}

fn v3_remote_status(bin: &Path, session: &str) -> V3Lookup {
    let Ok(out) = Command::new(bin).arg("sessions-list").output() else {
        return V3Lookup::Missing;
    };
    if !out.status.success() {
        return V3Lookup::Missing;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    match find_v3_status(&text, session) {
        Some(status) => V3Lookup::Status(status.map(str::to_string)),
        None => V3Lookup::Missing,
    }
}

/// Cari blok sesi dengan path tertentu di output `openvpn3 sessions-list`.
/// None = sesi tidak ada; Some(None) = ada tapi belum punya baris Status.
fn find_v3_status<'a>(text: &'a str, session: &str) -> Option<Option<&'a str>> {
    let mut found: Option<Option<&str>> = None;
    let mut in_block = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(path) = line.strip_prefix("Path:") {
            if in_block {
                break;
            }
            in_block = path.trim() == session;
            if in_block {
                found = Some(None);
            }
        } else if in_block {
            if let Some(status) = line.strip_prefix("Status:") {
                found = Some(Some(status.trim()));
            }
        }
    }
    found
}

fn map_v3_status(status: Option<&str>) -> Status {
    let Some(text) = status else {
        return Status::Connecting;
    };
    let lower = text.to_ascii_lowercase();
    if lower.contains("connected") && !lower.contains("disconnected") {
        return Status::Connected;
    }
    if lower.contains("failed") || lower.contains("error") {
        return Status::Error;
    }
    if lower.contains("terminated") || lower.contains("disconnected") || lower.contains("closed") {
        return Status::Disconnected;
    }
    Status::Connecting
}

fn v3_stats(bin: &Path, session: &str) -> Option<(u64, u64)> {
    let out = Command::new(bin)
        .args(["session-stats", "--json", "--session-path", session])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some((json_u64(&text, "BYTES_IN")?, json_u64(&text, "BYTES_OUT")?))
}

/// openvpn3 mencetak `"BYTES_IN" : 123` (spasi sebelum titik dua).
fn json_u64(text: &str, key: &str) -> Option<u64> {
    let pattern = format!("\"{key}\"");
    let rest = text[text.find(&pattern)? + pattern.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Semua nilai string untuk `key` pada JSON openvpn3 (format `"key" : "value"`).
fn json_strings(text: &str, key: &str) -> Vec<String> {
    let pattern = format!("\"{key}\"");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(&pattern) {
        rest = &rest[i + pattern.len()..];
        let Some(after) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let Some(after) = after.trim_start().strip_prefix('"') else {
            continue;
        };
        if let Some(end) = after.find('"') {
            out.push(after[..end].to_string());
            rest = &after[end..];
        }
    }
    out
}

/// Konfigurasi minta username/password interaktif (tanpa file kredensial).
fn needs_credentials(path: &Path) -> bool {
    fs::read_to_string(path)
        .map(|text| needs_credentials_text(&text))
        .unwrap_or(false)
}

fn needs_credentials_text(text: &str) -> bool {
    if text.contains("<auth-user-pass>") {
        return false;
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .any(|line| {
            let mut parts = line.split_whitespace();
            parts.next() == Some("auth-user-pass") && parts.next().is_none()
        })
}

/// Sama seperti `needs_credentials`, untuk profil di config manager.
fn profile_needs_credentials(bin: &Path, name: &str) -> bool {
    Command::new(bin)
        .args(["config-dump", "--config", name])
        .output()
        .map(|out| {
            out.status.success() && needs_credentials_text(&String::from_utf8_lossy(&out.stdout))
        })
        .unwrap_or(false)
}

fn find_bin(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(["/usr/sbin", "/usr/local/sbin", "/sbin"].map(PathBuf::from));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn free_port() -> Option<u16> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .ok()?
        .local_addr()
        .ok()
        .map(|a| a.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/aaa
     Created: 2026-12-14 19:00:00                    PID: 1234
       Owner: user                              Device: tun0
 Config name: /home/user/a.ovpn
Connected to: tcp:203.0.113.5:443
      Status: Connection, Client connected
-----------------------------------------------------------------------------

        Path: /net/openvpn/v3/sessions/bbb
     Created: 2026-12-14 19:01:00                    PID: 1235
      Status: Connection, Connecting
-----------------------------------------------------------------------------
";

    #[test]
    fn finds_status_of_matching_session() {
        assert_eq!(
            find_v3_status(LIST, "/net/openvpn/v3/sessions/bbb"),
            Some(Some("Connection, Connecting"))
        );
        assert_eq!(
            find_v3_status(LIST, "/net/openvpn/v3/sessions/aaa"),
            Some(Some("Connection, Client connected"))
        );
        assert_eq!(find_v3_status(LIST, "/net/openvpn/v3/sessions/ccc"), None);
    }

    #[test]
    fn maps_status_text() {
        assert_eq!(
            map_v3_status(Some("Connection, Client connected")),
            Status::Connected
        );
        assert_eq!(
            map_v3_status(Some("Connection, Connecting")),
            Status::Connecting
        );
        assert_eq!(
            map_v3_status(Some("Client, Connection terminated")),
            Status::Disconnected
        );
        assert_eq!(map_v3_status(Some("Connection failed")), Status::Error);
        assert_eq!(map_v3_status(None), Status::Connecting);
    }

    #[test]
    fn parses_stats_json() {
        // Format asli openvpn3 27: tab, spasi sebelum titik dua.
        let json =
            "{\n\t\"BYTES_IN\" : 171526,\n\t\"BYTES_OUT\" : 92692,\n\t\"PACKETS_IN\" : 571\n}";
        assert_eq!(json_u64(json, "BYTES_IN"), Some(171526));
        assert_eq!(json_u64(json, "BYTES_OUT"), Some(92692));
        assert_eq!(json_u64(json, "PACKETS_OUT"), None);
        let compact = "{\"BYTES_IN\": 123456, \"BYTES_OUT\": 7890}";
        assert_eq!(json_u64(compact, "BYTES_IN"), Some(123456));
        assert_eq!(json_u64(compact, "BYTES_OUT"), Some(7890));
    }

    #[test]
    fn parses_profile_names_from_json() {
        // Keluaran asli `openvpn3 configs-list --json` (openvpn3 27).
        let json = "{\n\t\"/net/openvpn/v3/configuration/2828\" : \n\t{\n\t\t\"acl\" : \n\t\t{\n\t\t\t\"owner\" : \"worka\"\n\t\t},\n\t\t\"name\" : \"VPNST\",\n\t\t\"valid\" : true\n\t}\n}";
        assert_eq!(json_strings(json, "name"), vec!["VPNST".to_string()]);
        assert!(json_strings(json, "missing").is_empty());
    }

    #[test]
    fn finds_running_session_for_config() {
        let list = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/aaa
 Config name: /home/user/a.ovpn
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/bbb
 Config name: /home/worka/argo.ovpn  (Config not available)
      Status: Connection, Client connected
-----------------------------------------------------------------------------
";
        assert_eq!(
            find_v3_session(list, "/home/user/a.ovpn"),
            Some("/net/openvpn/v3/sessions/aaa")
        );
        assert_eq!(
            find_v3_session(list, "/home/worka/argo.ovpn"),
            Some("/net/openvpn/v3/sessions/bbb")
        );
        assert_eq!(find_v3_session(list, "/home/user/other.ovpn"), None);
    }
}
