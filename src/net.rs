use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_BYTES: u64 = 1_500_000;
const MIN_BYTES: u64 = 256_000;
const MAX_BYTES: u64 = 4_000_000;
const TARGET_SECS: f64 = 1.2;
const INTERVAL: Duration = Duration::from_secs(15);
const CURL_FMT: &str = "%{time_connect} %{time_starttransfer} %{time_total} %{size_download}";

struct Inner {
    sample: Option<(f64, f64)>,
    at: Option<Instant>,
    error: Option<String>,
}

/// Monitor kecepatan internet berulang (live) lewat curl, tanpa menulis file.
pub struct Speed {
    inner: Arc<Mutex<Inner>>,
    started: bool,
}

impl Speed {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                sample: None,
                at: None,
                error: None,
            })),
            started: false,
        }
    }

    /// Mulai monitor sekali; tiap siklus mengukur latensi + throughput.
    pub fn poll(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let inner = self.inner.clone();
        thread::spawn(move || {
            let mut bytes = DEFAULT_BYTES;
            loop {
                let url = format!("https://speed.cloudflare.com/__down?bytes={bytes}");
                let out = Command::new("curl")
                    .args([
                        "-sS",
                        "--max-time",
                        "12",
                        "-o",
                        "/dev/null",
                        "-w",
                        CURL_FMT,
                        &url,
                    ])
                    .output();

                {
                    let mut i = inner.lock().unwrap();
                    let ok = match out {
                        Ok(o) if o.status.success() => {
                            match parse_curl(&String::from_utf8_lossy(&o.stdout)) {
                                Some((ping_s, bytes_per_s)) => {
                                    i.sample = Some((ping_s, bytes_per_s));
                                    i.at = Some(Instant::now());
                                    i.error = None;
                                    bytes = next_bytes(bytes_per_s);
                                    true
                                }
                                None => {
                                    i.error = Some("Format hasil curl tidak dikenali.".into());
                                    false
                                }
                            }
                        }
                        Ok(o) => {
                            let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                            i.error = Some(if msg.is_empty() {
                                "Uji kecepatan gagal.".into()
                            } else {
                                msg
                            });
                            false
                        }
                        Err(e) => {
                            i.error = Some(format!("curl tidak tersedia: {e}"));
                            false
                        }
                    };
                    if !ok {
                        // Perkecil unduhan berikutnya agar koneksi lambat tetap terukur.
                        bytes = (bytes / 2).max(MIN_BYTES);
                    }
                }
                thread::sleep(INTERVAL);
            }
        });
    }

    /// (latensi ms + Mbps, kapan sampel diambil, error)
    pub fn snapshot(&self) -> (Option<(f64, f64)>, Option<Instant>, Option<String>) {
        let i = self.inner.lock().unwrap();
        let sample = i
            .sample
            .map(|(ping_s, bytes_per_s)| (ping_s * 1000.0, bytes_per_s * 8.0 / 1_000_000.0));
        (sample, i.at, i.error.clone())
    }
}

/// (latensi koneksi TCP detik, byte/detik) dari output curl.
fn parse_curl(out: &str) -> Option<(f64, f64)> {
    let mut it = out.split_whitespace();
    let connect: f64 = it.next()?.parse().ok()?;
    let first: f64 = it.next()?.parse().ok()?;
    let total: f64 = it.next()?.parse().ok()?;
    let size: f64 = it.next()?.parse().ok()?;
    // Waktu transfer body saja; TTFB/handshake tidak dihitung sebagai throughput.
    let dt = if total > first { total - first } else { total };
    if !(connect.is_finite() && dt.is_finite() && dt > 0.0 && size > 0.0) {
        return None;
    }
    Some((connect, size / dt))
}

fn next_bytes(bytes_per_s: f64) -> u64 {
    (bytes_per_s * TARGET_SECS).clamp(MIN_BYTES as f64, MAX_BYTES as f64) as u64
}

/// Traceroute yang di-stream baris demi baris ke UI.
pub struct Trace {
    lines: Arc<Mutex<Vec<String>>>,
    child: Option<Child>,
    pub running: bool,
}

impl Trace {
    pub fn new() -> Self {
        Self {
            lines: Arc::new(Mutex::new(Vec::new())),
            child: None,
            running: false,
        }
    }

    pub fn start(&mut self, host: &str) {
        self.stop();
        self.lines.lock().unwrap().clear();
        let host = host.trim();
        if host.is_empty() {
            self.push("Host kosong.");
            return;
        }
        let spawned = Command::new("traceroute")
            .args(["-n", "-w", "2", "-q", "1", host])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        match spawned {
            Ok(mut c) => {
                if let Some(out) = c.stdout.take() {
                    self.reader(out);
                }
                if let Some(err) = c.stderr.take() {
                    self.reader(err);
                }
                self.child = Some(c);
                self.running = true;
            }
            Err(e) => self.push(&format!("Gagal menjalankan traceroute: {e}")),
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.running = false;
    }

    pub fn poll(&mut self) {
        if let Some(c) = self.child.as_mut() {
            if let Ok(Some(_)) = c.try_wait() {
                self.child = None;
                self.running = false;
            }
        }
    }

    pub fn output(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn reader<R: Read + Send + 'static>(&self, reader: R) {
        let lines = self.lines.clone();
        thread::spawn(move || {
            for line in BufReader::new(reader).lines().map_while(Result::ok) {
                let mut l = lines.lock().unwrap();
                l.push(line);
                if l.len() > 1000 {
                    l.drain(..200);
                }
            }
        });
    }

    fn push(&self, line: &str) {
        self.lines.lock().unwrap().push(line.to_string());
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_curl_output() {
        // throughput = size / (total - starttransfer)
        assert_eq!(
            parse_curl("0.012345 0.050000 0.250000 1000000\n"),
            Some((0.012345, 5_000_000.0))
        );
        // fallback ke total saat time_total <= time_starttransfer
        assert_eq!(
            parse_curl("0.1 0.2 0.2 200000"),
            Some((0.1, 1_000_000.0))
        );
        assert_eq!(parse_curl(""), None);
        assert_eq!(parse_curl("abc def ghi jkl"), None);
        assert_eq!(parse_curl("0.1 0.2 0.3 0"), None);
    }

    #[test]
    fn next_bytes_is_bounded() {
        assert_eq!(next_bytes(1_250_000.0), 1_500_000);
        assert_eq!(next_bytes(1.0), MIN_BYTES);
        assert_eq!(next_bytes(1e9), MAX_BYTES);
    }
}
