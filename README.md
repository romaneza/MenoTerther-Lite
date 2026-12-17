<div align="center">

<img src="docs/icon.png" width="140" alt="Ikon MenoTether lite" />

# MenoTether lite

**Colok kabel, jepret, foto langsung tampil di layar.**

MenoPreview versi kabel USB untuk fotografer: preview hasil jepretan di Mac atau PC Windows
secara real-time, tanpa Wi-Fi, tanpa FTP, tanpa ribet.

![macOS](https://img.shields.io/badge/macOS-10.15%20Catalina%2B-black?logo=apple)
![Windows](https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?logo=windows)
![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri)
![Rust](https://img.shields.io/badge/Rust-PTP%20over%20USB-B7410E?logo=rust)
![Versi](https://img.shields.io/badge/versi-0.1.6-F5B700)

<img src="docs/screenshot.jpg" width="900" alt="Tampilan MenoTether lite" />

</div>

---

## ✨ Kenapa MenoTether lite?

| | |
|---|---|
| 🔌 **Cukup kabel USB** | Tidak perlu atur Wi-Fi, IP address, atau FTP di kamera. Colok, nyalakan, selesai. |
| ⚡ **Cepat** | JPEG 2 MB tampil ±0,1 detik, RAW 20+ MB di bawah 1 detik (Canon, USB-C). |
| 💾 **Foto tetap aman di kartu** | Aplikasi cuma *menyalin* tiap foto baru ke komputer. File asli di kartu memori tidak disentuh. |
| 🎞️ **JPEG, HEIF & RAW** | CR3, CR2, NEF, ARW, RW2, … RAW+JPEG otomatis digabung jadi satu foto. |
| 🔍 **Cek fokus** | Zoom 100% sekali klik, geser untuk lihat detail, info EXIF lengkap di samping. |
| 🎛️ **JPEG saja atau JPEG + RAW** | Pilih di Pengaturan. Mode JPEG saja bikin transfer jauh lebih ringan saat jepret beruntun. |
| 📁 **Rapi otomatis** | Tersimpan di `Pictures/MenoTether/YYYY-MM-DD`. Folder bisa diganti. |
| 🖥️ **Mac lama juga jalan** | Mendukung macOS 10.15 Catalina (Intel & Apple Silicon) dan Windows 10/11. Tanpa install driver. |
| 🙌 **Preview saja** | Shutter, ISO, aperture dan semua setelan tetap di kamera. Kamu motret seperti biasa. |

> Butuh versi nirkabel? Pakai **MenoPreview** (lewat FTP, termasuk versi Android).

## 📷 Status kamera

| Kamera | Mac | Windows | Catatan |
|---|:---:|:---:|---|
| Canon EOS R5 | ✅ | ⏳ | Dites langsung |
| Canon EOS R6 Mark II | ✅ | ⏳ | JPEG & RAW+JPEG lancar (v0.1.3+) |
| Sony a6000 | ✅ | ⏳ | Mode PC Remote, termasuk jepret beruntun (v0.1.6+) |
| Canon EOS lain (R, RP, R6, R7, R8, 5D IV, 90D, …) | 🟡 | 🟡 | Protokol sama dengan R5, seharusnya jalan |
| Nikon, Fujifilm, Lumix, Sony lain | 🟡 | 🟡 | Lewat PTP standar, belum dites |

✅ sudah dites · 🟡 seharusnya jalan, belum dites · ⏳ build ada, belum dites

Punya kamera lain dan sudah coba? Kabari hasilnya (sertakan file log, lihat di bawah).

## ⬇️ Download

Unduh installer versi terbaru di halaman **[Releases](../../releases/latest)**:

- **macOS** (10.15 Catalina ke atas, Intel & Apple Silicon): file `.dmg`.
- **Windows** 10/11: installer `-setup.exe` (atau `.msi`).

Build terbaru dari setiap perubahan tetap tersedia di tab **[Actions](../../actions)** (bagian **Artifacts**).
Untuk rilis baru: naikkan `version` di `src-tauri/tauri.conf.json`, tulis `RELEASE_NOTES.md`, lalu merge ke
`main`; workflow **Release** akan build dan menerbitkannya otomatis.

**macOS:** karena aplikasi belum ditandatangani Apple, saat pertama kali dibuka klik kanan ikon aplikasi →
**Open** → **Open**. Cukup sekali.

**Windows:** kalau muncul SmartScreen, klik **More info** → **Run anyway**.

## 🚀 Cara pakai

1. Buka **MenoTether lite**. Aplikasi langsung menunggu kamera.
2. Colok kamera dengan kabel USB lalu nyalakan.
3. Nama kamera muncul di bagian atas (misalnya `Canon EOS R5`) dengan status **Terhubung**.
4. Jepret seperti biasa. Foto baru muncul dalam 1 sampai 2 detik.

Yang perlu diketahui:
- Foto yang **sudah ada** di kartu sebelum kamera dicolok **tidak** disalin, hanya jepretan baru.
- Video dilewati.
- Centang **Ikuti foto terbaru** supaya layar selalu pindah ke jepretan terakhir. Matikan kalau mau
  memeriksa foto lama sambil tetap motret.

## ⚙️ Setelan kamera per merek

### Canon
- Matikan **Wi-Fi / Bluetooth** di menu *Wireless*. Banyak Canon mematikan USB selama wireless aktif.
- Tutup **EOS Utility** (dan pastikan tidak jalan di background).
- Atur **Auto power off** ke *Disable* selama sesi supaya kamera tidak tidur.
- Foto tetap disimpan ke kartu memori kamera seperti biasa.

### Sony (a6000, a6x00, a7 series, …)
- Menu **USB Connection** → **PC Remote**.
- Perhatikan: di mode PC Remote, banyak model Sony menyimpan foto **hanya ke komputer** dan tidak ke kartu.
  Opsi JPEG saja tidak berlaku untuk Sony, semua file yang dikirim kamera ikut disalin.

### Nikon, Fujifilm, Lumix, dan lainnya
- Set mode USB ke **PTP** atau **MTP/PTP** (bukan *Mass Storage*) bila kamera punya pilihannya.

## 🎛️ Pengaturan

Klik **Pengaturan** di kanan atas:

| Setelan | Fungsi |
|---|---|
| **Folder penyimpanan** | Lokasi foto. Bawaan: `Pictures/MenoTether`. |
| **Subfolder per tanggal** | Bikin folder `YYYY-MM-DD` tiap hari. |
| **File yang disalin** | *JPEG + RAW* (semua) atau *JPEG saja* (RAW dilewati, tetap aman di kartu). Langsung berlaku tanpa restart. |

## ⏱️ Kecepatan transfer (terukur)

| Kamera | File | Waktu salin |
|---|---|---|
| Canon EOS R6 Mark II | CR3 ±21 MB | ±0,6 detik |
| Canon / Sony | JPEG ±2 MB | ±0,1 – 0,2 detik |
| Sony a6000 (USB 2.0) | ARW ±24 MB | ±1,0 – 1,4 detik |

Pakai kabel bawaan / USB-C yang bagus dan colok langsung ke komputer (bukan lewat hub) untuk hasil terbaik.

## 🛠️ Kalau ada masalah

| Masalah | Solusi |
|---|---|
| Kamera tidak terdeteksi | Tutup Photos, Image Capture, Lightroom, Capture One, EOS Utility. Hanya satu aplikasi yang bisa memakai kamera. Lalu cabut-colok kabel. |
| Canon: USB tidak mau tersambung | Matikan Wi-Fi/Bluetooth kamera. |
| Canon: muncul tulisan **PC Full** | Sudah diperbaiki di v0.1.3. Update ke versi terbaru. |
| Sony: sambung-putus terus | Pastikan *USB Connection* = **PC Remote**, lalu update ke versi terbaru. |
| Kamera mati sendiri | Auto power off kamera → *Disable*. |
| Transfer lambat | Ganti kabel / port, hindari hub, atau pakai mode *JPEG saja*. |

### 📄 File log
Setiap sesi menulis log lengkap ke **`menotether-log.txt`** di folder foto hari itu
(contoh: `Pictures/MenoTether/2026-12-13/menotether-log.txt`). Baris pertama mencatat versi aplikasi.
Kirim file ini kalau melaporkan masalah.

> Di macOS, aplikasi menghentikan sebentar layanan kamera bawaan sistem (`PTPCamera`) supaya bisa memakai kabel.
> Ini sama seperti aplikasi tethering lain dan pulih sendiri setelah kamera dicabut.

## 🔧 Cara kerja (teknis)

- **Protokol PTP lewat USB**, ditulis sendiri di Rust (tanpa gphoto2).
- **Canon EOS:** mode event Canon. Aplikasi bertanya "ada foto baru?" beberapa kali per detik dan menyalin
  file begitu kamera selesai menulis ke kartu. Tujuan simpan kamera dipastikan **kartu memori**, jadi foto
  tidak pernah hanya ada di komputer.
- **Sony:** handshake *PC Remote* Sony, lalu tiap jepretan diambil dari memori kamera. Jepretan beruntun
  dihitung dari penghitung foto di kamera, jadi tidak ada yang tertinggal.
- **Merek lain:** event standar PTP `ObjectAdded`, ditambah pengecekan daftar file tiap 2 detik.
- **macOS:** libusb (dibundel di dalam aplikasi). **Windows:** driver bawaan Windows (WPD / MTP),
  jadi tidak perlu Zadig atau driver tambahan.
- Pipeline preview (thumbnail, EXIF, pasangan RAW+JPEG) sama dengan MenoPreview.

## 🧑‍💻 Untuk developer

```
ui/                 Tampilan (HTML/JS/CSS biasa, sama dengan MenoPreview)
src-tauri/src/
  ptp/              Klien PTP: framing USB, dataset, event Canon EOS, kamera tiruan untuk tes
  tether.rs         Worker: cari kamera → sesi → tunggu foto baru → salin → preview
  backend_usb.rs    macOS: libusb
  backend_wpd.rs    Windows: Windows Portable Devices
  library.rs        Preview, thumbnail, EXIF, pasangan RAW+JPEG
  media.rs
docs/               Ikon & screenshot README
```

```bash
# Tes protokol terhadap kamera tiruan (Canon EOS, Sony PC Remote, PTP generik)
cd src-tauri && cargo test --lib

# Build lokal
npm install && npx tauri build
```

Build resmi lewat GitHub Actions (**MenoTether lite (macOS + Windows)**): menjalankan tes, membangun `.dmg`
Universal dan installer Windows, serta memastikan binary macOS tetap kompatibel dengan 10.15 Catalina.

---

<div align="center">
Dibuat untuk fotografer yang mau lihat hasil jepretan di layar besar, <b>sekarang juga</b>. 📸
</div>
