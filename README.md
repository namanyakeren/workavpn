# WorkaVPN

GUI ringan untuk mengelola koneksi OpenVPN di Linux. Dibangun dengan Rust + egui,
dikemas sebagai AppImage. Engine memakai `openvpn3` atau `openvpn` yang sudah terpasang.

## Fitur

- Deteksi otomatis engine: **OpenVPN 3 (`openvpn3`)** dipakai bila terpasang, jika tidak
  memakai **OpenVPN 2 (`openvpn`)**. Bila keduanya ada, engine bisa dipilih di panel kiri.
- Menyambung dari **file `.ovpn`/`.conf`** langsung, atau (untuk OpenVPN 3) dari **profil
  yang sudah terdaftar** di `openvpn3 configs-list`.
- Daftar konfigurasi `.ovpn`/`.conf` dari folder pilihan, lihat & edit isi file, simpan.
- Hubungkan / putuskan / restart koneksi (OpenVPN 2 lewat `pkexec`, OpenVPN 3 lewat
  service `openvpn3` sebagai user).
- Statistik live: download, upload, total data, durasi (management interface untuk
  OpenVPN 2, `session-stats` untuk OpenVPN 3).
- Minimize/tutup ke tray (StatusNotifierItem/AppIndicator): ikon tray menampilkan status,
  kecepatan internet live, dan total download/upload ringkas
  (`Terhubung 42.3Mbps ↓1.5M ↑300K`); klik ikon atau menu **Tampilkan WorkaVPN** untuk
  membuka lagi, **Keluar** untuk keluar. Tombol **Tray** di header menyembunyikan jendela
  secara manual.
- Prompt username/password atau password private key saat diminta OpenVPN.
- Kecepatan internet live: latensi + throughput diukur berulang otomatis (tanpa tombol),
  jadi bisa dibandingkan sebelum dan sesudah VPN.
- Traceroute live.
- Log OpenVPN hanya di memori (tidak pernah ditulis ke disk).

## Kebutuhan runtime

| Paket | Fungsi |
|-------|--------|
| `openvpn3` **atau** `openvpn` | engine koneksi (salah satu) |
| `polkit` (`pkexec`) | hanya untuk engine OpenVPN 2 (menjalankan sebagai root) |
| `traceroute` | fitur traceroute |
| `curl` | monitor kecepatan |

Debian/Ubuntu: `sudo apt install openvpn3 traceroute curl`
(atau `sudo apt install openvpn policykit-1 traceroute curl`)
Fedora: `sudo dnf install openvpn3 traceroute curl`
Arch: `sudo pacman -S openvpn3 traceroute curl`

Untuk OpenVPN 3, pastikan service `openvpn3` aktif dan user ada di grup `openvpn`.

Monitor kecepatan mengunduh data uji dari `speed.cloudflare.com` ke `/dev/null` (tanpa
file) tiap ~15 detik. Ukuran unduhan menyesuaikan kecepatan terakhir (~1,2 detik data,
256 KB–4 MB) supaya lebih hemat kuota tanpa mengubah sifat pengukuran: latensi dari waktu
koneksi TCP, throughput dari byte yang benar-benar diterima dibagi waktu transfer.

## Profil OpenVPN 3

Profil yang sudah terdaftar muncul di panel kiri pada bagian **Profil terdaftar**.
Daftarkan sekali dari terminal, lalu bisa dipakai dari aplikasi tanpa memilih file:

```bash
openvpn3 config-import --config ~/namafile.ovpn --name NAMA-PROFIL
openvpn3 configs-list
```

Profil hanya tersedia untuk engine OpenVPN 3; engine OpenVPN 2 selalu memakai file.

## Tray / panel atas

Ikon tray memakai protokol StatusNotifierItem (AppIndicator):

- **KDE Plasma, Cinnamon, XFCE, MATE, LXQt**: didukung bawaan.
- **GNOME**: perlu ekstensi AppIndicator yang **aktif**: `sudo apt install
  gnome-shell-extension-appindicator` (Debian/Ubuntu, nama ekstensi
  `ubuntu-appindicators@ubuntu.com`), `sudo dnf install
  gnome-shell-extension-appindicator` (Fedora). Aktifkan lewat aplikasi **Extensions**
  atau `gnome-extensions enable <nama-ekstensi>`, dan pastikan
  `gsettings get org.gnome.shell disable-user-extensions` bernilai `false`. Bila belum
  muncul, **login ulang**. Tanpa host tray, aplikasi menampilkan petunjuk di header, tombol
  **Tray** nonaktif, dan jendela tidak pernah disembunyikan (agar tidak yatim).
- **X11 dan XWayland**: minimize, tombol tutup, atau tombol **Tray** menyembunyikan
  jendela dari taskbar ke tray. Di sesi Wayland, aplikasi otomatis memakai XWayland bila
  tersedia supaya hide/tampilkan-ulang bekerja. Jika host tray hilang (mis. shell
  di-restart), jendela dibuka kembali otomatis.
- **Wayland murni (tanpa XWayland)**: compositor tidak mengizinkan aplikasi menyembunyikan
  jendelanya sendiri, jadi minimize/tutup tetap perilaku standar desktop; ikon tray (bila
  host tray ada) tetap menampilkan status, kecepatan, dan total data.

## Build

```bash
cargo build --release
./target/release/workavpn
```

## AppImage

Butuh `cargo`, `curl`, dan ImageMagick (`convert`).

```bash
./packaging/build-appimage.sh
# hasil: target/WorkaVPN-x86_64.AppImage
```

Jika distro tidak punya `libfuse2`, jalankan dengan
`APPIMAGE_EXTRACT_AND_RUN=1 ./WorkaVPN-x86_64.AppImage`.

## Tanpa jejak

Aplikasi tidak membuat file log, cache, atau file pengaturan. Folder konfigurasi
tidak diingat antar sesi (ketik ulang tiap buka). Satu-satunya penulisan ke disk
adalah saat Anda menekan **Simpan** di editor konfigurasi, ke file yang Anda pilih.

OpenVPN dijalankan sebagai proses foreground; output-nya ditangkap ke memori dan
ditampilkan di bagian "Log OpenVPN". Bila file `.ovpn` sendiri memuat opsi
`log`/`status`, hapus baris itu agar tidak ada yang ditulis OpenVPN.

Catatan untuk engine OpenVPN 3: file `.ovpn` diimpor sebagai profil sekali pakai
(`single-use`) yang dibuang lagi saat sesi berakhir, jadi tidak menetap di config
manager. Service OpenVPN 3 tetap menulis log sesinya sendiri di `/var/lib/openvpn3`
(perilaku engine, di luar aplikasi ini). Engine OpenVPN 2 tidak meninggalkan jejak.

Bila Anda sudah tersambung lewat `openvpn3` dari terminal atau `openvpn3-session@`
systemd, putuskan dulu sebelum menyambung dari aplikasi: dua tunnel ke server yang sama
memakai subnet dan rute yang sama, sehingga trafik bisa keluar lewat tunnel yang salah
dan aplikasi internal tampak tidak bisa diakses. Aplikasi memakai ulang sesi yang sudah
berjalan hanya bila konfigurasinya sama dan terlihat oleh user Anda; sesi milik root
(mis. `openvpn3-session@VPNST`) tidak terlihat sehingga tidak terdeteksi.
