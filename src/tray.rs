use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use eframe::egui;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, StandardItem};
use ksni::{Icon, OfflineReason, ToolTip};

use crate::vpn::Status;

pub enum Action {
    Restore,
    Quit,
}

pub struct Tray {
    tx: Sender<Action>,
    ctx: egui::Context,
    online: Arc<AtomicBool>,
    status: Status,
    bytes_in: u64,
    bytes_out: u64,
    speed: Option<(f64, f64)>,
}

/// Handle tray + kanal aksi + status apakah host tray benar-benar tersedia.
pub fn spawn(ctx: egui::Context) -> (Option<Handle<Tray>>, Receiver<Action>, Arc<AtomicBool>) {
    let (tx, rx) = mpsc::channel();
    let online = Arc::new(AtomicBool::new(true));
    let tray = Tray {
        tx,
        ctx,
        online: online.clone(),
        status: Status::Disconnected,
        bytes_in: 0,
        bytes_out: 0,
        speed: None,
    };
    // Desktop tanpa watcher StatusNotifierItem tetap jalan tanpa tray (minimize biasa).
    let handle = tray.assume_sni_available(true).spawn().ok();
    (handle, rx, online)
}

impl Tray {
    pub fn set(
        &mut self,
        status: Status,
        bytes_in: u64,
        bytes_out: u64,
        speed: Option<(f64, f64)>,
    ) {
        self.status = status;
        self.bytes_in = bytes_in;
        self.bytes_out = bytes_out;
        self.speed = speed;
    }

    fn send(&self, action: Action) {
        let _ = self.tx.send(action);
        self.ctx.request_repaint();
    }

    fn restore(&self) {
        self.send(Action::Restore);
    }

    fn label(&self) -> String {
        label(self.status, self.speed, self.bytes_in, self.bytes_out)
    }

    fn speed_label(&self) -> String {
        self.speed
            .map(|(ping, mbps)| format!("{:.1} Mbps ({ping:.0} ms)", mbps))
            .unwrap_or_else(|| "—".into())
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "workavpn".into()
    }

    fn title(&self) -> String {
        format!("WorkaVPN — {}", self.status.label())
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![icon(self.status)]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.title(),
            description: format!(
                "Status: {}\nKecepatan: {}\nDownload: {}\nUpload: {}",
                self.status.label(),
                self.speed_label(),
                crate::fmt_bytes(self.bytes_in),
                crate::fmt_bytes(self.bytes_out)
            ),
            ..Default::default()
        }
    }

    fn x_ayatana_label(&self) -> String {
        self.label()
    }

    fn x_ayatana_label_guide(&self) -> String {
        "Menghubungkan 999.9Mbps ↓999.9G ↑999.9G".into()
    }

    fn icon_accessible_desc(&self) -> String {
        self.title()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.restore();
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        self.restore();
    }

    fn watcher_online(&self) {
        self.online.store(true, Ordering::Release);
        self.ctx.request_repaint();
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        self.online.store(false, Ordering::Release);
        self.ctx.request_repaint();
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.label(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Tampilkan WorkaVPN".into(),
                activate: Box::new(|t: &mut Self| t.restore()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Keluar".into(),
                activate: Box::new(|t: &mut Self| t.send(Action::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn label(status: Status, speed: Option<(f64, f64)>, rx: u64, tx: u64) -> String {
    let mut out = status.label().to_string();
    if let Some((_, mbps)) = speed {
        out.push_str(&format!(" {}", fmt_mbps(mbps)));
    }
    out.push_str(&format!(" ↓{} ↑{}", fmt_short(rx), fmt_short(tx)));
    out
}

fn fmt_mbps(mbps: f64) -> String {
    if mbps >= 100.0 {
        format!("{mbps:.0}Mbps")
    } else {
        format!("{mbps:.1}Mbps")
    }
}

fn fmt_short(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n}B")
    } else {
        format!("{value:.1}{}", UNITS[unit])
    }
}

fn color(status: Status) -> [u8; 3] {
    match status {
        Status::Disconnected => [0x6b, 0x72, 0x80],
        Status::Connecting | Status::Stopping => [0x9a, 0x6d, 0x00],
        Status::Connected => [0x1f, 0x8a, 0x5a],
        Status::Error => [0xb0, 0x30, 0x30],
    }
}

fn icon(status: Status) -> Icon {
    const N: i32 = 32;
    let [r, g, b] = color(status);
    let mut data = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let dx = x * 2 - (N - 1);
            let dy = y * 2 - (N - 1);
            if dx * dx + dy * dy <= (N - 1) * (N - 1) - 64 {
                data.extend_from_slice(&[0xff, r, g, b]);
            } else {
                data.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    Icon {
        width: N,
        height: N,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_is_compact() {
        assert_eq!(
            label(Status::Connected, Some((12.0, 42.3)), 1_572_864, 2048),
            "Terhubung 42.3Mbps ↓1.5M ↑2.0K"
        );
        assert_eq!(
            label(Status::Connected, None, 1_572_864, 2048),
            "Terhubung ↓1.5M ↑2.0K"
        );
        assert_eq!(
            label(Status::Disconnected, Some((9.0, 5.25)), 0, 0),
            "Terputus 5.2Mbps ↓0B ↑0B"
        );
    }

    #[test]
    fn icon_is_argb_circle() {
        let ic = icon(Status::Connected);
        assert_eq!(ic.width, 32);
        assert_eq!(ic.height, 32);
        assert_eq!(ic.data.len(), 32 * 32 * 4);
        let center = (16 * 32 + 16) * 4;
        assert_eq!(&ic.data[center..center + 4], &[0xff, 0x1f, 0x8a, 0x5a]);
        assert_eq!(&ic.data[0..4], &[0, 0, 0, 0]);
    }
}
