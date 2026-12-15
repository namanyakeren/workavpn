use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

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
        thread::spawn(move || loop {
            let out = Command::new("curl")
                .args([
                    "-sS",
                    "--max-time",
                    "12",
                    "-o",
                    "/dev/null",
                    "-w",
                    "%{time_connect} %{speed_download}",
                    "https://speed.cloudflare.com/__down?bytes=3000000",
                ])
                .output();

            {
                let mut i = inner.lock().unwrap();
                match out {
                    Ok(o) if o.status.success() => {
                        match parse_curl(&String::from_utf8_lossy(&o.stdout)) {
                            Some((ping_s, bytes_per_s)) => {
                                i.sample = Some((ping_s, bytes_per_s));
                                i.at = Some(Instant::now());
                                i.error = None;
                            }
                            None => i.error = Some("Format hasil curl tidak dikenali.".into()),
                        }
                    }
                    Ok(o) => {
                        let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                        i.error = Some(if msg.is_empty() {
                            "Uji kecepatan gagal.".into()
                        } else {
                            msg
                        });
                    }
                    Err(e) => i.error = Some(format!("curl tidak tersedia: {e}")),
                }
            }
            thread::sleep(Duration::from_secs(8));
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

fn parse_curl(out: &str) -> Option<(f64, f64)> {
    let mut it = out.split_whitespace();
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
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
    use super::parse_curl;

    #[test]
    fn parses_curl_output() {
        assert_eq!(
            parse_curl("0.012345 1234567.8\n"),
            Some((0.012345, 1234567.8))
        );
        assert_eq!(parse_curl(""), None);
        assert_eq!(parse_curl("abc def"), None);
    }
}
