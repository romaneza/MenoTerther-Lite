## MenoTether lite v0.1.6

Preview hasil jepretan lewat **kabel USB** di Mac atau PC Windows. Tampilan sama seperti MenoPreview, tanpa perlu WiFi atau FTP.

### ⬇️ File yang diunduh

| Platform | File |
|---|---|
| 🍎 macOS 10.15 Catalina ke atas (Intel & Apple Silicon) | file `.dmg` (universal) |
| 🪟 Windows 10/11 | file `-setup.exe` (disarankan) atau `.msi` |

### ✨ Yang baru

- **Sony jepret beruntun (burst) lancar.** Semua foto dalam satu burst ikut tersalin, tidak hanya foto pertama.
- **Sony a6000 stabil** dalam mode *PC Remote*: tidak ada lagi sambung-putus atau I/O error.
- **Canon tidak lagi "PC Full".** Foto tetap tersimpan ke kartu memori kamera, sekaligus tersalin ke komputer (sejak v0.1.3).
- **Log debug lengkap** di folder hari itu (`menotether-log.txt`), mencatat versi aplikasi, untuk melacak masalah koneksi.

### ✅ Sudah dites

| Kamera | Mac | Windows | Catatan |
|---|---|---|---|
| Canon EOS R5 | ✅ | ⏳ | Dites langsung |
| Canon EOS R6 Mark II | ✅ | ⏳ | JPEG & RAW+JPEG lancar |
| Sony a6000 | ✅ | ⏳ | Mode PC Remote, termasuk jepret beruntun |
| Canon EOS lain, Nikon, Fujifilm, Lumix | 🟡 | 🟡 | Belum dites, seharusnya jalan lewat PTP |

⏳ **Versi Windows belum dites dengan kamera asli.** Laporan hasil tes sangat diterima!

### ⚠️ Catatan instalasi

Aplikasi belum ditandatangani (unsigned):
- **macOS:** klik kanan aplikasi → **Open** → **Open** (cukup sekali).
- **Windows:** kalau muncul SmartScreen, klik **More info** → **Run anyway**.
- **Canon:** matikan Wi-Fi/Bluetooth kamera dulu. **Sony:** set *USB Connection* = **PC Remote**.
