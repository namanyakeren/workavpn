STACK : RUST
TARGET MACHINE : all linux distro
FINAL FILE : .APPIMAGE
BASIC CONCEPT : mempermudah mengelola openvpn dilinux, karena saat ini untuk linux tidak ada GUI semuanya CLI
PRODUCT : aplikasi gui untuk mengelola koneksi openvpn 
    1. manage koneksi openvpn dilinux, start, stop restart dsb
    2. manage config vpnya
    3. stats live, upload, download, penggunaan data, traceroute live, speed internet sebelum melalui vpn, sesudah melalui vpn
BOUNDARIES : 
    1. tidak menulis log sama sekali, tidak meninggalkan jejak apapun di folder manapun
    2. engine tetap memakai openvpn/openvpn3 yang sudah terinstall di machine. 