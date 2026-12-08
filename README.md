# TCP/IP Printer Server

Print server mandiri untuk Linux yang meneruskan RAW TCP port 9100 ke printer
Bluetooth Classic SPP/RFCOMM. Dibuat sebagai pengganti ESP32 untuk beban job
besar dan beberapa kasir sekaligus, khususnya untuk kebutuhan aplikasi kasir
[MAXsi POS](https://github.com/maxsipos/).

## Quick Start

```bash
git clone https://github.com/herijaya/tcp-ip-printer-server.git
cd tcp-ip-printer-server
cargo build --release
sudo scripts/install.sh
```

Setelah instalasi:

1. Buka `http://IP-PC:8080/`.
2. Cari dan hubungkan printer dari dashboard.
3. Atur aplikasi kasir menggunakan IP PC, port `9100`, dan protokol RAW TCP.

## Tampilan dashboard

![Dashboard TCP/IP Printer Server](docs/dashboard.png)

## Cara kerja

```text
Android / Windows / Linux
          │
          │ RAW TCP :9100
          ▼
 TCP/IP Printer Server (Rust)
          │
          ├── spool job ke disk
          ├── antrean FIFO
          └── Bluetooth RFCOMM
                    │
                    ▼
                  RPP02N
```

Setiap koneksi TCP adalah satu print job. Data disimpan dahulu sebagai `.part`,
lalu diubah atomik menjadi `.job` setelah client menutup koneksi. Worker tunggal
mencetak job FIFO sehingga data antarkasir tidak tercampur.

Job yang sedang dicetak memakai ekstensi `.printing`. Jika service/PC mati saat
mencetak, job tersebut dipindahkan ke `spool/failed` saat boot dan tidak diulang
otomatis. Jika pengiriman Bluetooth gagal setelah job mungkin terkirim sebagian,
seluruh antrean juga dipindahkan ke `failed` untuk mencegah nota ganda.

## Fitur

- Satu binary Rust untuk Linux x86_64.
- RAW TCP print server port 9100.
- Bluetooth Classic RFCOMM melalui BlueZ.
- Printer USB melalui queue/driver CUPS.
- Printer jaringan RAW TCP/IP, umumnya port 9100.
- Spool job ke disk, bukan menahan job besar di RAM.
- Banyak client dapat mengirim bersamaan.
- FIFO worker dan reconnect Bluetooth.
- Mode satu printer per port atau printer utama dengan beberapa backup.
- Dashboard status, pencarian, pairing, dan konfigurasi printer di port 8080.
- Batas ukuran dan jumlah job.
- Autostart serta restart otomatis melalui systemd.
- Log melalui journald.

## Persyaratan

- Linux dengan BlueZ dan systemd.
- Dongle Bluetooth yang didukung kernel `btusb`.
- Printer Bluetooth Classic SPP/ESC-POS.
- Rust hanya diperlukan untuk build, tidak diperlukan pada PC tujuan.

## Build

```bash
cargo build --release
```

Hasil binary:

```text
target/release/maxsi-bluetooth-print-server
```

Untuk menjalankan mode pengembangan tanpa akses direktori sistem:

```bash
cargo run -- --config config.dev.toml
```

Kemudian buka `http://127.0.0.1:8080/` dan pilih printer dari dashboard.
Mode development menggunakan RAW TCP port `19100` agar tidak bentrok dengan
printer server atau emulator lokal yang memakai port standar `9100`.

## Hubungkan printer

Printer dipilih langsung dari dashboard, tanpa mengedit `config.toml`:

1. Nyalakan printer Bluetooth.
2. Buka `http://IP-PC:8080/`.
3. Isi PIN printer (umumnya `0000` atau `1234`).
4. Tekan **Cari printer**.
5. Tekan **Pilih & hubungkan** pada printer yang benar.

Dashboard melakukan pairing, menandai printer sebagai tepercaya, menyimpan nama
dan MAC, lalu worker akan menggunakannya untuk job berikutnya. Channel SPP
RPP02N umumnya `1` dan dapat diubah pada Pengaturan lanjutan.

## Mode printer

`Satu printer · satu port` memberikan listener dan spool terpisah kepada setiap
printer. Contoh: kasir `9100`, dapur `9101`, dan bar `9102`.

`Printer utama + backup` memakai satu port. Printer pertama menjadi utama dan
printer berikutnya dicoba sesuai urutan jika koneksi gagal sebelum satu byte pun
terkirim. Jika kegagalan terjadi setelah sebagian data terkirim, failover tidak
dilakukan untuk mencegah nota tercetak ganda.

Penambahan printer, perubahan mode, dan perubahan port membutuhkan restart
service agar listener TCP dibuat ulang.

## Printer USB melalui driver

Pastikan printer USB sudah ditambahkan pada pengaturan printer Linux dan muncul
pada `lpstat -p`. Setelah itu buka dashboard, tekan **Cari printer USB**, lalu
pilih queue CUPS yang sesuai. Printer USB dapat memakai port mandiri maupun
menjadi printer utama/backup bersama printer Bluetooth.

Job ESC/POS dikirim melalui CUPS dengan opsi `raw` agar byte kontrol nota tidak
diubah filter driver. CUPS tetap menangani koneksi USB, spool, dan status queue.

## Printer TCP/IP

Tekan **Tambah TCP/IP** pada dashboard, kemudian isi nama serta alamat tujuan,
misalnya `192.168.1.50:9100`. Port di kartu printer adalah port masuk yang
digunakan aplikasi POS, sedangkan alamat tujuan adalah IP dan port fisik printer.
Printer jaringan dapat digunakan pada mode port mandiri maupun sebagai printer
utama/backup.

Skrip berikut hanya cadangan jika pairing melalui dashboard ditolak BlueZ:

```bash
scripts/pair-printer.sh 5A:4A:42:F7:42:C0
```

## Instalasi

```bash
cargo build --release
sudo scripts/install.sh
```

Installer membuat:

```text
/usr/local/bin/maxsi-bluetooth-print-server
/etc/maxsi-bluetooth-print-server/config.toml
/var/lib/maxsi-bluetooth-print-server/spool/
/etc/systemd/system/maxsi-bluetooth-print-server.service
```

Dashboard:

```text
http://IP-PC:8080/
```

Aplikasi POS:

```text
Host     : IP PC
Port     : 9100
Protocol : RAW TCP
Format   : ESC/POS
```

## Pengelolaan service

```bash
sudo systemctl status maxsi-bluetooth-print-server
sudo systemctl restart maxsi-bluetooth-print-server
sudo journalctl -u maxsi-bluetooth-print-server -f
```

## Pindah ke PC lain

1. Salin folder project atau paket binary release.
2. Pastikan BlueZ aktif dan dongle Bluetooth terdeteksi.
3. Jalankan installer.
4. Buka dashboard lalu cari dan hubungkan printer.
5. Arahkan aplikasi POS ke IP PC baru port 9100.

Antrean tidak perlu disalin. Jika ingin memindahkan konfigurasi, salin hanya
`config.toml`; jangan menyalin database pairing BlueZ atau private key host.

## Keamanan

Walaupun autentikasi tersedia, batasi port dashboard dan printer hanya untuk
jaringan LAN tepercaya menggunakan firewall. Jangan mengekspos keduanya ke
internet. Data print job dapat mengandung informasi transaksi; direktori spool
harus hanya dapat dibaca oleh user service.

Password dashboard bersifat opsional dan kondisi instalasi awal adalah tanpa
password. Password disimpan sebagai hash Argon2. Setelah diaktifkan, dashboard
dan API konfigurasi membutuhkan login tanpa username.

Jika password terlupa, lakukan instalasi ulang bersih:

```bash
sudo scripts/uninstall.sh
cargo build --release
sudo scripts/install.sh
```

Uninstall bersih menghapus konfigurasi, password, dan seluruh spool. Pastikan
tidak ada job penting sebelum menjalankannya.

## Status pengujian

- Unit test konfigurasi Rust: lulus.
- Build dan pengembangan: Linux x86_64 dengan systemd serta BlueZ.
- Printer pengembangan: thermal Bluetooth Classic SPP `RPP02N`.
- Transport yang dicakup kode: Bluetooth RFCOMM, queue CUPS, dan printer RAW
  TCP/IP.

Model printer lain dapat bekerja jika menggunakan protokol yang sama, tetapi
tetap perlu diuji pada perangkat masing-masing.

## Proyek terkait

- [ESP32 Print Server](https://github.com/herijaya/esp32-print-server) — pilihan
  tanpa PC untuk printer thermal Bluetooth Classic.
- [ESC/P2 Printer Emulator](https://github.com/herijaya/printer-emulator-esc-p2)
  — preview hasil cetak ESC/P2 tanpa printer fisik.
- [MAXsi POS](https://github.com/maxsipos/) — ekosistem aplikasi kasir yang
  menjadi kebutuhan awal proyek ini.
