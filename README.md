<img src="docs/icon.png" width="128" alt="MenoTether lite" />

# MenoTether lite

**MenoPreview versi kabel.** Colok kamera ke Mac atau PC Windows dengan kabel USB, jepret seperti biasa,
dan foto langsung tampil di layar dengan tampilan yang sama seperti MenoPreview.

- **Preview saja.** Kamera tidak dikendalikan dari komputer: shutter, ISO, aperture dan semua setelan tetap di kamera.
- **Foto tetap di kartu memori.** Aplikasi hanya menyalin tiap foto baru ke komputer lalu menampilkannya.
- **JPEG, HEIF & RAW** (CR3, CR2, NEF, ARW, …), RAW+JPEG digabung jadi satu, info EXIF, zoom 100% untuk cek fokus.
- **macOS 10.15 Catalina ke atas** (Intel & Apple Silicon) dan **Windows 10/11**. Tanpa install driver.

## Cara pakai

1. Buka **MenoTether lite**. Aplikasi langsung menunggu kamera.
2. Colok kamera dengan kabel USB lalu nyalakan. Nama kamera muncul di atas (misalnya `Canon EOS R5`).
3. Jepret di kamera. Foto baru muncul dalam 1–2 detik dan tersimpan di
   `Pictures/MenoTether/YYYY-MM-DD` (bisa diganti di **Pengaturan**).

Foto yang sudah ada di kartu sebelum kamera dicolok **tidak** disalin; hanya jepretan baru.
Video dilewati.

## Tips

| Masalah | Solusi |
|---|---|
| Kamera tidak terdeteksi | Tutup Photos, Image Capture, Lightroom, Capture One dan **EOS Utility**: hanya satu aplikasi yang bisa memakai kamera. Cabut-colok kabel. |
| Canon: USB tidak tersambung | Matikan **Wi-Fi/Bluetooth** di kamera (menu Wireless). Banyak Canon menonaktifkan USB saat wireless aktif. |
| Kamera mati sendiri | Atur **Auto power off** kamera ke *Disable* selama sesi. |
| Transfer lambat | Pakai kabel USB-C bawaan / USB 3 dan colok langsung ke laptop (bukan lewat hub). |

Di macOS, aplikasi menghentikan sebentar layanan kamera bawaan sistem (`PTPCamera`) supaya kabel bisa dipakai.
Ini sama seperti yang dilakukan aplikasi tethering lain dan pulih sendiri setelah kamera dicabut.

## Cara kerja (teknis)

- Protokol **PTP** lewat USB. Untuk Canon EOS (termasuk R5) dipakai mode event Canon: aplikasi menanyakan
  "ada foto baru?" beberapa kali per detik, lalu menyalin file begitu kamera selesai menulis ke kartu.
  Satu-satunya hal yang diatur di kamera adalah *simpan ke kartu memori*, supaya foto tidak pernah hanya
  ada di komputer.
- **Sony** (mis. a6000, a7): set *USB Connection* kamera ke **PC Remote**. Aplikasi melakukan handshake
  Sony (seperti gphoto2) lalu mengambil tiap jepretan dari memori kamera. Pada sebagian model Sony,
  mode PC Remote menyimpan foto **hanya ke komputer**, tidak ke kartu.
- Merek lain: event standar PTP `ObjectAdded`, ditambah cek daftar file tiap 2 detik.
- **macOS:** libusb (dibundel di dalam aplikasi). **Windows:** driver bawaan Windows (WPD / MTP extension),
  jadi Explorer tetap bisa membuka kamera seperti biasa.
- Log lengkap protokol ada di `menotether-log.txt` di folder foto hari itu. Kirim file ini kalau ada masalah.

## Struktur

```
ui/                 Tampilan (sama dengan MenoPreview)
src-tauri/src/
  ptp/              Klien PTP: framing USB, dataset, event Canon EOS (+ kamera tiruan untuk tes)
  tether.rs         Worker: cari kamera → sesi → tunggu foto baru → salin → preview
  backend_usb.rs    macOS: libusb
  backend_wpd.rs    Windows: Windows Portable Devices
  library.rs        Preview, thumbnail, EXIF, pasangan RAW+JPEG (sama dengan MenoPreview)
  media.rs
```

Tes: `cd src-tauri && cargo test --lib` (menjalankan alur Canon EOS dan PTP generik terhadap kamera tiruan).

Build: `npm install && npx tauri build` (atau GitHub Actions: workflow **MenoTether lite (macOS + Windows)**).
