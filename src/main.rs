mod mgmt;
mod net;
mod tray;
mod vpn;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};

use vpn::Status;

const ACCENT: Color32 = Color32::from_rgb(0x2e, 0x9e, 0x6b);

fn main() -> eframe::Result {
    // Wayland tidak mengizinkan aplikasi menyembunyikan jendela sendiri; lewat
    // XWayland (bila ada) hide/tampilkan-ulang bekerja, sehingga minimize ke tray jalan.
    if x11_available() {
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::remove_var("WAYLAND_SOCKET");
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([780.0, 620.0])
            .with_min_inner_size([660.0, 520.0]),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "WorkaVPN",
        options,
        Box::new(|cc| {
            let mut visuals = egui::Visuals::light();
            visuals.selection.bg_fill = ACCENT;
            visuals.selection.stroke = egui::Stroke::new(1.0, Color32::WHITE);
            visuals.hyperlink_color = ACCENT;
            visuals.panel_fill = Color32::from_rgb(0xf6, 0xf9, 0xf7);
            visuals.faint_bg_color = Color32::from_rgb(0xec, 0xf3, 0xef);
            cc.egui_ctx.set_visuals(visuals);
            Ok(Box::new(App::new(cc.egui_ctx.clone())))
        }),
    )
}

struct App {
    dir: String,
    configs: Vec<PathBuf>,
    profiles: Vec<String>,
    sel: Option<vpn::Target>,
    text: String,
    dirty: bool,
    msg: String,
    vpn: vpn::Vpn,
    engines: Vec<vpn::Engine>,
    engine: vpn::Engine,
    centered: bool,
    auth_user: String,
    auth_pass: String,
    speed: net::Speed,
    trace: net::Trace,
    trace_host: String,
    hidden: bool,
    can_hide: bool,
    gnome: bool,
    was_minimized: bool,
    quitting: bool,
    tray_handle: Option<ksni::blocking::Handle<tray::Tray>>,
    tray_rx: std::sync::mpsc::Receiver<tray::Action>,
    tray_online: std::sync::Arc<std::sync::atomic::AtomicBool>,
    tray_last: Option<(Status, u64, u64, Option<(u32, u32)>)>,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let engines = vpn::available_engines();
        let engine = engines.first().copied().unwrap_or(vpn::Engine::V2);
        let (tray_handle, tray_rx, tray_online) = tray::spawn(ctx);
        let gnome = ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
            .iter()
            .any(|k| {
                std::env::var(k)
                    .map(|v| v.to_ascii_lowercase().contains("gnome"))
                    .unwrap_or(false)
            });
        let mut app = Self {
            dir: std::env::var("HOME").unwrap_or_else(|_| "/".into()),
            configs: Vec::new(),
            profiles: Vec::new(),
            sel: None,
            text: String::new(),
            dirty: false,
            msg: String::new(),
            vpn: vpn::Vpn::new(),
            engines,
            engine,
            centered: false,
            auth_user: String::new(),
            auth_pass: String::new(),
            speed: net::Speed::new(),
            trace: net::Trace::new(),
            trace_host: "1.1.1.1".into(),
            hidden: false,
            can_hide: x11_available(),
            gnome,
            was_minimized: false,
            quitting: false,
            tray_handle,
            tray_rx,
            tray_online,
            tray_last: None,
        };
        app.refresh();
        app
    }

    fn tray_available(&self) -> bool {
        self.tray_handle.is_some() && self.tray_online.load(std::sync::atomic::Ordering::Acquire)
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.hidden = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    }

    fn show(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn handle_tray_actions(&mut self, ctx: &egui::Context) {
        while let Ok(action) = self.tray_rx.try_recv() {
            match action {
                tray::Action::Restore => self.show(ctx),
                tray::Action::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn refresh(&mut self) {
        self.configs.clear();
        let dir = expand(&self.dir);
        match fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let is_cfg = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "ovpn" | "conf"))
                        .unwrap_or(false);
                    if is_cfg && path.is_file() {
                        self.configs.push(path);
                    }
                }
                self.configs.sort();
                self.msg = format!("{} konfigurasi ditemukan.", self.configs.len());
            }
            Err(e) => self.msg = format!("Tidak bisa membaca {}: {e}", dir.display()),
        }
        self.profiles = vpn::v3_profiles();
    }

    fn select(&mut self, path: PathBuf) {
        if self.dirty {
            self.msg = "Simpan dulu perubahan sebelum pindah konfigurasi.".into();
            return;
        }
        match fs::read_to_string(&path) {
            Ok(text) => {
                self.text = text;
                self.sel = Some(vpn::Target::File(path));
                self.dirty = false;
                self.msg.clear();
            }
            Err(e) => self.msg = format!("Gagal membaca {}: {e}", path.display()),
        }
    }

    fn select_profile(&mut self, name: String) {
        if self.dirty {
            self.msg = "Simpan dulu perubahan sebelum pindah konfigurasi.".into();
            return;
        }
        self.sel = Some(vpn::Target::Profile(name));
        self.dirty = false;
        self.msg.clear();
    }

    fn config_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Konfigurasi");
        let Some(target) = self.sel.clone() else {
            ui.weak("Pilih file .ovpn/.conf atau profil terdaftar di panel kiri.");
            return;
        };
        let path = match target {
            vpn::Target::Profile(name) => {
                ui.monospace(&name);
                ui.weak("Profil dari config manager OpenVPN 3; isinya tidak diedit di sini.");
                return;
            }
            vpn::Target::File(path) => path,
        };
        ui.horizontal(|ui| {
            ui.monospace(path.display().to_string());
            if self.dirty {
                ui.colored_label(Color32::from_rgb(230, 180, 60), "belum disimpan");
            }
            if ui
                .add_enabled(self.dirty, egui::Button::new("Simpan"))
                .clicked()
            {
                match fs::write(&path, &self.text) {
                    Ok(_) => {
                        self.dirty = false;
                        self.msg = "Konfigurasi disimpan.".into();
                    }
                    Err(e) => self.msg = format!("Gagal menyimpan: {e}"),
                }
            }
        });
        let resp = ui.add(
            egui::TextEdit::multiline(&mut self.text)
                .code_editor()
                .desired_rows(8)
                .desired_width(f32::INFINITY),
        );
        if resp.changed() {
            self.dirty = true;
        }
    }

    fn stats_ui(&mut self, ui: &mut egui::Ui, snap: &vpn::Snapshot) {
        ui.heading("Statistik koneksi");
        egui::Grid::new("stats")
            .num_columns(2)
            .spacing([20.0, 4.0])
            .show(ui, |ui| {
                ui.label("Status");
                ui.colored_label(status_color(snap.status), snap.status.label());
                ui.end_row();
                ui.label("Konfigurasi");
                match snap.config.clone().or_else(|| self.sel.clone()) {
                    Some(target) => {
                        let full = target.label();
                        let short = match &target {
                            vpn::Target::File(p) => p
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| full.clone()),
                            vpn::Target::Profile(name) => name.clone(),
                        };
                        ui.monospace(short).on_hover_text(full);
                    }
                    None => {
                        ui.weak("belum dipilih");
                    }
                }
                ui.end_row();
                ui.label("Durasi");
                ui.label(duration_label(snap.since));
                ui.end_row();
                ui.label("Download");
                ui.label(fmt_bytes(snap.bytes_in));
                ui.end_row();
                ui.label("Upload");
                ui.label(fmt_bytes(snap.bytes_out));
                ui.end_row();
                ui.label("Total data");
                ui.label(fmt_bytes(snap.bytes_in + snap.bytes_out));
                ui.end_row();
            });
    }

    fn speed_ui(&mut self, ui: &mut egui::Ui, status: Status) {
        let (sample, at, error) = self.speed.snapshot();
        ui.heading("Kecepatan internet");
        match sample {
            Some((ping_ms, mbps)) => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{mbps:.1} Mbps"))
                            .size(26.0)
                            .strong()
                            .color(ACCENT),
                    );
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{ping_ms:.0} ms")).size(16.0));
                });
                ui.weak(format!(
                    "{} · diperbarui {}",
                    if status == Status::Connected {
                        "via VPN"
                    } else {
                        "langsung"
                    },
                    ago(at)
                ));
            }
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Mengukur...");
                });
            }
        }
        if let Some(e) = error {
            ui.colored_label(Color32::from_rgb(0xb0, 0x30, 0x30), e);
        }
    }

    fn trace_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Traceroute live");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.trace_host).desired_width(140.0));
            let running = self.trace.running;
            if ui
                .add_enabled(!running, egui::Button::new("Mulai"))
                .clicked()
            {
                let host = self.trace_host.clone();
                self.trace.start(&host);
            }
            if ui.add_enabled(running, egui::Button::new("Stop")).clicked() {
                self.trace.stop();
            }
        });
        let lines = self.trace.output();
        egui::ScrollArea::vertical()
            .id_salt("trace_out")
            .max_height(150.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if lines.is_empty() {
                    ui.weak("Belum ada output.");
                }
                for line in &lines {
                    ui.monospace(line);
                }
            });
    }

    fn log_ui(&mut self, ui: &mut egui::Ui, snap: &vpn::Snapshot) {
        egui::CollapsingHeader::new("Log OpenVPN (hanya di memori)")
            .default_open(false)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("ovpn_log")
                    .max_height(160.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &snap.log {
                            ui.monospace(line);
                        }
                    });
            });
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.vpn.poll();
        self.speed.poll();
        self.trace.poll();

        let snap = self.vpn.snapshot();
        let speed = self.speed.snapshot().0;
        let speed_key = speed.map(|(ping, mbps)| (ping as u32, (mbps * 10.0) as u32));
        let key = (snap.status, snap.bytes_in, snap.bytes_out, speed_key);
        if self.tray_last != Some(key) {
            self.tray_last = Some(key);
            if let Some(handle) = &self.tray_handle {
                handle.update(|t| t.set(snap.status, snap.bytes_in, snap.bytes_out, speed));
            }
        }
        self.handle_tray_actions(ctx);
        if self.hidden && !self.tray_available() {
            // Jangan sampai jendela hilang tanpa ikon tray untuk membukanya lagi.
            self.show(ctx);
        }

        if !self.quitting {
            let close = ctx.input(|i| i.viewport().close_requested());
            if close && self.tray_available() && self.can_hide {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !self.hidden {
                    self.hide(ctx);
                }
            }
            let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
            if minimized
                && !self.was_minimized
                && !self.hidden
                && self.tray_available()
                && self.can_hide
            {
                self.hide(ctx);
            }
            self.was_minimized = minimized;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let snap = self.vpn.snapshot();
        let busy = !matches!(snap.status, Status::Disconnected | Status::Error);
        let ctx = ui.ctx().clone();

        // Pusatkan jendela pada frame pertama (diabaikan di Wayland; compositor yang atur).
        if !self.centered {
            let info = ctx.input(|i| i.viewport().clone());
            if let Some(monitor) = info.monitor_size {
                let size = info
                    .inner_rect
                    .map(|r| r.size())
                    .unwrap_or_else(|| egui::vec2(780.0, 620.0));
                let pos = ((monitor - size) * 0.5).max(egui::Vec2::ZERO);
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos.to_pos2()));
                self.centered = true;
            }
        }

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("WorkaVPN");
                ui.add_space(8.0);
                ui.colored_label(
                    status_color(snap.status),
                    RichText::new(snap.status.label()).strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let restart = if busy {
                        egui::Button::new(
                            RichText::new("Restart").color(Color32::from_rgb(0x3a, 0x2f, 0x00)),
                        )
                        .fill(Color32::from_rgb(0xe6, 0xb8, 0x00))
                    } else {
                        egui::Button::new("Restart")
                    };
                    if ui.add_enabled(busy, restart).clicked() {
                        if let Some(cfg) = self.vpn.snapshot().config {
                            self.vpn.start(&cfg, self.engine, ctx.clone());
                        }
                    }
                    let stop = if busy {
                        egui::Button::new(RichText::new("Putuskan").color(Color32::WHITE))
                            .fill(Color32::from_rgb(0xc0, 0x39, 0x2b))
                    } else {
                        egui::Button::new("Putuskan")
                    };
                    if ui.add_enabled(busy, stop).clicked() {
                        self.vpn.stop();
                    }
                    let can_connect = !busy && self.sel.is_some() && !self.engines.is_empty();
                    let connect_button = if can_connect {
                        egui::Button::new(RichText::new("Hubungkan").color(Color32::WHITE))
                            .fill(ACCENT)
                    } else {
                        egui::Button::new("Hubungkan")
                    };
                    if ui.add_enabled(can_connect, connect_button).clicked() {
                        if let Some(cfg) = self.sel.clone() {
                            self.vpn.start(&cfg, self.engine, ctx.clone());
                        }
                    }
                    let tray_ok = self.tray_available() && self.can_hide;
                    let tray_hint = if !self.tray_available() {
                        "Host tray tidak aktif. GNOME: pasang ekstensi AppIndicator lalu login ulang."
                    } else if !self.can_hide {
                        "Jendela tidak bisa disembunyikan di sesi ini."
                    } else {
                        "Sembunyikan ke tray"
                    };
                    let tray = ui
                        .add_enabled(tray_ok, egui::Button::new("Tray"))
                        .on_disabled_hover_text(tray_hint)
                        .on_hover_text(tray_hint);
                    if tray.clicked() {
                        self.hide(&ctx);
                    }
                });
            });
            if let Some(err) = &snap.error {
                ui.colored_label(Color32::from_rgb(0xb0, 0x30, 0x30), err);
            }
            if self.gnome && !self.tray_available() {
                ui.weak("Minimize ke panel atas nonaktif: pasang & aktifkan ekstensi AppIndicator GNOME, lalu login ulang bila belum muncul.")
                    .on_hover_text("Debian/Ubuntu: sudo apt install gnome-shell-extension-appindicator, aktifkan di aplikasi Extensions, dan pastikan gsettings org.gnome.shell disable-user-extensions bernilai false");
            }
            ui.add_space(4.0);
        });

        egui::Panel::left("configs")
            .resizable(true)
            .default_size(300.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Folder konfigurasi").strong());
                        ui.horizontal(|ui| {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.dir)
                                    .hint_text("/home/user/ovpn"),
                            );
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                self.refresh();
                            }
                            if ui.button("Muat").clicked() {
                                self.refresh();
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label("Mesin:");
                            if self.engines.is_empty() {
                                ui.colored_label(
                                    Color32::from_rgb(0xb0, 0x30, 0x30),
                                    "openvpn/openvpn3 tidak ditemukan",
                                );
                            } else {
                                ui.add_enabled_ui(!busy, |ui| {
                                    egui::ComboBox::from_id_salt("engine")
                                        .selected_text(self.engine.label())
                                        .show_ui(ui, |ui| {
                                            for engine in &self.engines {
                                                ui.selectable_value(
                                                    &mut self.engine,
                                                    *engine,
                                                    engine.label(),
                                                );
                                            }
                                        });
                                });
                            }
                        });
                        if self.engine != vpn::Engine::V3
                            && matches!(self.sel, Some(vpn::Target::Profile(_)))
                        {
                            self.sel = None;
                        }
                        ui.separator();
                        ui.label(RichText::new("Berkas .ovpn").strong());
                        let configs = self.configs.clone();
                        for path in configs {
                            let name = path
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            let selected =
                                self.sel.as_ref() == Some(&vpn::Target::File(path.clone()));
                            if ui.selectable_label(selected, name).clicked() {
                                self.select(path);
                            }
                        }
                        if self.configs.is_empty() {
                            ui.weak("Tidak ada file di folder itu.");
                        }
                        if self.engine == vpn::Engine::V3 {
                            ui.separator();
                            ui.label(RichText::new("Profil terdaftar").strong());
                            let profiles = self.profiles.clone();
                            for name in profiles {
                                let selected =
                                    self.sel.as_ref() == Some(&vpn::Target::Profile(name.clone()));
                                if ui.selectable_label(selected, &name).clicked() {
                                    self.select_profile(name);
                                }
                            }
                            if self.profiles.is_empty() {
                                ui.weak("Belum ada profil di config manager openvpn3.");
                            }
                        }
                        ui.separator();
                        self.stats_ui(ui, &snap);
                        ui.separator();
                        self.trace_ui(ui);
                    });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !self.msg.is_empty() {
                        ui.weak(&self.msg);
                    }
                    self.speed_ui(ui, snap.status);
                    ui.separator();
                    self.config_ui(ui);
                    ui.separator();
                    self.log_ui(ui, &snap);
                });
        });

        if let Some(kind) = &snap.auth {
            let is_auth = kind == "Auth";
            egui::Window::new("Autentikasi OpenVPN")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    if is_auth {
                        ui.label("Username");
                        ui.text_edit_singleline(&mut self.auth_user);
                    }
                    ui.label(if is_auth {
                        "Password"
                    } else {
                        "Password private key"
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.auth_pass)
                            .password(true)
                            .desired_width(220.0),
                    );
                    if ui.button("Kirim").clicked() {
                        let user = self.auth_user.clone();
                        self.vpn.send_auth(kind, &user, &self.auth_pass);
                        self.auth_pass.clear();
                    }
                });
        }
    }
}

/// X11/XWayland tersedia? Hanya backend itu yang bisa hide + tampilkan ulang jendela.
fn x11_available() -> bool {
    let Ok(disp) = std::env::var("DISPLAY") else {
        return false;
    };
    let (host, num) = disp.rsplit_once(':').unwrap_or(("", ""));
    !host.is_empty() || local_x_socket(num).is_some()
}

fn local_x_socket(display: &str) -> Option<PathBuf> {
    let num = display.split('.').next()?;
    if num.is_empty() {
        return None;
    }
    let path = PathBuf::from(format!("/tmp/.X11-unix/X{num}"));
    path.exists().then_some(path)
}

fn expand(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

fn status_color(status: Status) -> Color32 {
    match status {
        Status::Disconnected => Color32::from_rgb(0x6b, 0x72, 0x80),
        Status::Connecting | Status::Stopping => Color32::from_rgb(0x9a, 0x6d, 0x00),
        Status::Connected => Color32::from_rgb(0x1f, 0x8a, 0x5a),
        Status::Error => Color32::from_rgb(0xb0, 0x30, 0x30),
    }
}

fn duration_label(since: Option<Instant>) -> String {
    let secs = since.map(|t| t.elapsed().as_secs()).unwrap_or(0);
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

fn ago(at: Option<Instant>) -> String {
    match at {
        Some(t) => format!("{} s lalu", t.elapsed().as_secs()),
        None => "—".into(),
    }
}

pub(crate) fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_bytes;

    #[test]
    fn bytes_formatting() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1023), "1023 B");
        assert_eq!(fmt_bytes(1024), "1.00 KB");
        assert_eq!(fmt_bytes(1536), "1.50 KB");
        assert_eq!(fmt_bytes(5 * 1024 * 1024), "5.00 MB");
    }
}
