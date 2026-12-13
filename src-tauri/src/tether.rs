//! The tether worker: waits for a camera on the USB cable, opens a PTP session, watches
//! for new shots and copies each one into the session folder, then hands it to the
//! [`Library`] (same preview/EXIF pipeline as MenoPreview).
//!
//! Preview only: the camera is never told to take a picture and no shooting setting is
//! changed. The one thing set on Canon bodies is "save to memory card", so photos keep
//! landing on the card exactly as without the cable.

use crate::library::{Library, Sink};
use crate::media::{self, Kind};
use crate::ptp::canon::{self, EosEvent};
use crate::ptp::*;
use serde_json::json;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const LOG_FILE: &str = "menotether-log.txt";

/// Something that can find a connected camera and open a PTP transport to it.
pub trait Backend: Send {
    /// Returns an opened transport and a label for logs, or None when no camera is found.
    fn find(&mut self, log: &Logger) -> Option<(Box<dyn Transport>, String)>;
}

/// Logs to the UI (via the sink) and to `<folder>/menotether-log.txt` for diagnosis.
#[derive(Clone)]
pub struct Logger {
    sink: Arc<dyn Sink>,
    file: Arc<Mutex<Option<std::fs::File>>>,
}

impl Logger {
    pub fn new(sink: Arc<dyn Sink>, folder: &Path) -> Self {
        let file = std::fs::OpenOptions::new().create(true).append(true).open(folder.join(LOG_FILE)).ok();
        Self { sink, file: Arc::new(Mutex::new(file)) }
    }
    /// Shown in the activity panel and written to the log file.
    pub fn ui(&self, level: &str, msg: impl Into<String>) {
        let msg = msg.into();
        self.file_only(&format!("[{level}] {msg}"));
        self.sink.log(level, msg);
    }
    /// Only written to the log file (protocol details).
    pub fn debug(&self, msg: impl AsRef<str>) {
        self.file_only(msg.as_ref());
    }
    fn file_only(&self, msg: &str) {
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{} {}", chrono::Local::now().format("%H:%M:%S%.3f"), msg);
        }
    }
    pub fn emit(&self, event: &str, payload: serde_json::Value) {
        self.sink.emit(event, payload);
    }
}

pub struct Tether {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub camera: Arc<Mutex<Option<String>>>,
    /// Skip RAW files (copy JPEG/HEIF only). Can be changed while running.
    pub jpeg_only: Arc<AtomicBool>,
}

impl Tether {
    pub fn start(backend: Box<dyn Backend>, lib: Arc<Library>, sink: Arc<dyn Sink>, rt: tokio::runtime::Handle) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let camera = Arc::new(Mutex::new(None));
        let log = Logger::new(sink, &lib.root);
        let jpeg_only = Arc::new(AtomicBool::new(false));
        let w = Worker {
            stop: stop.clone(),
            camera: camera.clone(),
            jpeg_only: jpeg_only.clone(),
            raw_only_only_warned: false,
            sony: false,
            lib,
            log,
            rt,
            backend,
        };
        let thread = std::thread::Builder::new().name("tether".into()).spawn(move || w.run()).ok();
        Self { stop, thread, camera, jpeg_only }
    }

    /// Stop the worker and wait for it to release the camera.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Tether {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    camera: Arc<Mutex<Option<String>>>,
    lib: Arc<Library>,
    log: Logger,
    rt: tokio::runtime::Handle,
    backend: Box<dyn Backend>,
    jpeg_only: Arc<AtomicBool>,
    raw_only_only_warned: bool,
    /// Sony PC Remote: the shot exists only in camera RAM, so it is always copied.
    sony: bool,
}

impl Worker {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn sleep(&self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until && !self.stopped() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn run(mut self) {
        self.log.debug(format!("==== MenoTether lite v{} worker start ({}) ====", env!("CARGO_PKG_VERSION"), std::env::consts::OS));
        while !self.stopped() {
            let found = self.backend.find(&self.log);
            let Some((t, label)) = found else {
                self.sleep(1500);
                continue;
            };
            self.log.debug(format!("device found: {label} via {}", t.kind()));
            let mut cam = Camera::new(t);
            let res = self.session(&mut cam);
            cam.close_session();
            let was = self.camera.lock().unwrap().take();
            self.log.emit("camera", json!({ "connected": false }));
            match res {
                Ok(()) => {
                    if let Some(name) = was {
                        self.log.ui("info", format!("{name} dilepas"));
                    }
                }
                Err(e) => {
                    let name = was.unwrap_or(label);
                    self.log.ui("warn", format!("Koneksi ke {name} terputus: {e}"));
                }
            }
            self.sleep(2000);
        }
        self.log.debug("==== worker stop ====");
    }

    fn session(&mut self, cam: &mut Camera<dyn Transport>) -> Result<()> {
        cam.open_session()?;
        let di = cam.device_info()?;
        let name = di.display_name();
        self.log.debug(format!(
            "DeviceInfo: manufacturer={:?} model={:?} vendor_ext={} desc={:?} ops={:04X?} events={:04X?}",
            di.manufacturer, di.model, di.vendor_ext_id, di.vendor_ext_desc, di.operations, di.events
        ));
        *self.camera.lock().unwrap() = Some(name.clone());
        self.log.emit("camera", json!({ "connected": true, "name": name }));
        self.log.ui("ok", format!("{name} terhubung lewat {}. Silakan memotret.", cam.t.kind()));
        if di.is_canon_eos() {
            self.watch_canon(cam, &di)
        } else if di.is_sony_remote() {
            self.watch_sony(cam)
        } else {
            self.watch_generic(cam)
        }
    }

    // ---------------- Canon EOS ----------------

    fn watch_canon(&mut self, cam: &mut Camera<dyn Transport>, di: &DeviceInfo) -> Result<()> {
        if let Err(e) = cam.op(OC_CANON_EOS_SET_REMOTE_MODE, &[1]) {
            self.log.debug(format!("SetRemoteMode(1) failed: {e}"));
        }
        cam.op(OC_CANON_EOS_SET_EVENT_MODE, &[1])?;
        if di.supports(OC_CANON_EOS_SET_REQUEST_OLC_INFO_GROUP) {
            match cam.t.transact(OC_CANON_EOS_SET_REQUEST_OLC_INFO_GROUP, &[0x1FFF], None, false) {
                Err(e @ PtpError::Io(_)) => return Err(e),
                r => self.log.debug(format!("SetRequestOLCInfoGroup -> {:?}", r.map(|r| r.code))),
            }
        }

        // The first GetEvent calls dump the camera's whole state (and sometimes existing
        // folders/files). Skip that so only shots taken from now on are copied, but note
        // where the camera currently stores shots.
        let mut dest_now: Option<u32> = None;
        let mut dest_avail: Vec<u32> = Vec::new();
        let drained = self.drain_eos(cam, &mut dest_now, &mut dest_avail)?;
        self.log.debug(format!(
            "initial event dump: {drained} records skipped; capture destination now={dest_now:?} allowed={dest_avail:?}"
        ));

        // Keep shots on the memory card. 4 means "computer" (camera RAM, waiting for the
        // host): that is what makes the camera say "PC Full". Use the camera's own card
        // value (the first allowed value that is not 4), usually 1.
        let card = dest_avail
            .iter()
            .copied()
            .find(|v| *v != CANON_EOS_CAPTUREDEST_PC)
            .or(dest_now.filter(|v| *v != 0 && *v != CANON_EOS_CAPTUREDEST_PC))
            .unwrap_or(1);
        let mut dest_ok = dest_now == Some(card);
        if !dest_ok {
            let mut d = Vec::new();
            put_u32(&mut d, 12);
            put_u32(&mut d, DPC_CANON_EOS_CAPTURE_DESTINATION);
            put_u32(&mut d, card);
            for attempt in 0..10 {
                match cam.t.transact(OC_CANON_EOS_SET_DEVICE_PROP_VALUE_EX, &[], Some(&d), false) {
                    Ok(r) if r.code == RC_OK => {
                        dest_ok = true;
                        break;
                    }
                    Ok(r) => self.log.debug(format!("set capture destination {card} attempt {attempt}: 0x{:04X}", r.code)),
                    Err(e @ PtpError::Io(_)) => return Err(e),
                    Err(e) => self.log.debug(format!("set capture destination {card} attempt {attempt}: {e}")),
                }
                std::thread::sleep(Duration::from_millis(200));
                let _ = self.get_eos_events(cam)?;
            }
        }
        self.log.debug(format!("capture destination = card ({card}): {dest_ok}"));
        if !dest_ok {
            // Could not switch to the card: shots go to the computer. Report free space so
            // the camera does not refuse with "PC Full"; they arrive as RequestTransfer.
            self.log.ui("warn", "Kamera tidak mau menyimpan ke kartu; foto hanya akan tersimpan di komputer ini.");
            match cam.t.transact(OC_CANON_EOS_PC_HDD_CAPACITY, &[0x0FFF_FFFF, 0x0000_1000, 1], None, false) {
                Ok(r) => self.log.debug(format!("PCHDDCapacity -> 0x{:04X}", r.code)),
                Err(e @ PtpError::Io(_)) => return Err(e),
                Err(e) => self.log.debug(format!("PCHDDCapacity failed: {e}")),
            }
        }

        let mut seen: HashSet<u32> = HashSet::new();
        while !self.stopped() {
            let evs = self.get_eos_events(cam)?;
            for ev in evs {
                match ev {
                    EosEvent::ObjectAdded { handle, format, size, name, .. } => {
                        self.log.debug(format!("ObjectAdded h=0x{handle:08X} fmt=0x{format:04X} size={size} name={name:?}"));
                        if format == OFC_ASSOCIATION || !seen.insert(handle) {
                            continue;
                        }
                        self.copy(cam, handle, &name, size)?;
                    }
                    EosEvent::RequestTransfer { handle, size, name } => {
                        self.log.debug(format!("RequestTransfer h=0x{handle:08X} size={size} name={name:?}"));
                        if seen.insert(handle) {
                            self.copy(cam, handle, &name, size)?;
                        }
                        let _ = cam.op(OC_CANON_EOS_TRANSFER_COMPLETE, &[handle]);
                    }
                    EosEvent::PropValue { prop, value } => {
                        if prop == DPC_CANON_EOS_CAPTURE_DESTINATION {
                            self.log.debug(format!("capture destination changed to {value}"));
                        }
                    }
                    EosEvent::PropAvail { .. } => {}
                    // routine status/OLC/storage updates: not worth logging
                    EosEvent::Other(0xC1A5 | 0xC18B | 0xC185 | 0xC184 | 0xC1F6 | 0xC18E) => {}
                    EosEvent::Other(t) => self.log.debug(format!("event 0x{t:04X}")),
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Ok(())
    }

    /// Read events until the camera has nothing more to say (max ~4 s).
    fn drain_eos(&self, cam: &mut Camera<dyn Transport>, now: &mut Option<u32>, avail: &mut Vec<u32>) -> Result<usize> {
        let start = Instant::now();
        let mut n = 0;
        loop {
            let evs = self.get_eos_events(cam)?;
            let empty = evs.is_empty();
            n += evs.len();
            for ev in evs {
                match ev {
                    EosEvent::PropValue { prop, value } if prop == DPC_CANON_EOS_CAPTURE_DESTINATION => *now = Some(value),
                    EosEvent::PropAvail { prop, values } if prop == DPC_CANON_EOS_CAPTURE_DESTINATION => *avail = values,
                    _ => {}
                }
            }
            if (empty && start.elapsed() > Duration::from_millis(400)) || start.elapsed() > Duration::from_secs(4) {
                return Ok(n);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn get_eos_events(&self, cam: &mut Camera<dyn Transport>) -> Result<Vec<EosEvent>> {
        for _ in 0..40 {
            let r = cam.t.transact(OC_CANON_EOS_GET_EVENT, &[], None, true)?;
            match r.code {
                RC_OK => return Ok(canon::parse_events(&r.data)),
                RC_DEVICE_BUSY => std::thread::sleep(Duration::from_millis(100)),
                c => return Err(PtpError::Response(OC_CANON_EOS_GET_EVENT, c)),
            }
        }
        Ok(Vec::new())
    }

    // ---------------- Sony (PC Remote mode) ----------------

    /// Sony bodies only allow shooting while connected in "PC Remote" USB mode. After the
    /// SDIO handshake (as libgphoto2 does) every shot is announced with event 0xC201 and
    /// waits in camera memory under the fixed handle 0xFFFFC001 until the host fetches it.
    fn watch_sony(&mut self, cam: &mut Camera<dyn Transport>) -> Result<()> {
        self.sony = true;
        // phases 1 and 2, extended device info (protocol 300, else 200), phase 3
        let r1 = cam.t.transact(OC_SONY_SDIO_CONNECT, &[1, 0, 0], None, true);
        self.log.debug(format!("SDIOConnect(1): {:?}", r1.as_ref().map(|r| r.code)));
        if let Err(e @ PtpError::Io(_)) = r1 { return Err(e); }
        let r2 = cam.t.transact(OC_SONY_SDIO_CONNECT, &[2, 0, 0], None, true);
        self.log.debug(format!("SDIOConnect(2): {:?}", r2.as_ref().map(|r| r.code)));
        if let Err(e @ PtpError::Io(_)) = r2 { return Err(e); }
        let ok300 = matches!(cam.t.transact(OC_SONY_GET_EXT_DEVICE_INFO, &[0x12C], None, true), Ok(ref r) if r.code == RC_OK);
        if !ok300 {
            let r = cam.t.transact(OC_SONY_GET_EXT_DEVICE_INFO, &[0xC8], None, true);
            self.log.debug(format!("GetExtDeviceInfo(200): {:?}", r.as_ref().map(|r| r.code)));
            if let Err(e @ PtpError::Io(_)) = r { return Err(e); }
        }
        let r3 = cam.t.transact(OC_SONY_SDIO_CONNECT, &[3, 0, 0], None, true);
        self.log.debug(format!("SDIOConnect(3): {:?}", r3.as_ref().map(|r| r.code)));
        if let Err(e @ PtpError::Io(_)) = r3 { return Err(e); }

        let mut last_check = Instant::now();
        let mut can_poll = true;
        while !self.stopped() {
            let ev = cam.t.poll_event(250)?;
            let Some(ev) = ev else {
                // Bursts can be announced by a single event: keep checking the
                // ObjectInMemory counter about once a second.
                if can_poll && last_check.elapsed() > Duration::from_secs(1) {
                    last_check = Instant::now();
                    if self.sony_in_memory(cam)?.is_none() {
                        can_poll = false;
                    } else {
                        self.sony_fetch(cam, false)?;
                    }
                }
                continue;
            };
            if ev.code != 0xC203 {
                self.log.debug(format!("sony event 0x{:04X} {:08X?}", ev.code, ev.params));
            }
            if ev.code == EC_SONY_OBJECT_ADDED || ev.code == EC_OBJECT_ADDED {
                let h = ev.params.first().copied().unwrap_or(SONY_SHOT_HANDLE);
                if h != SONY_SHOT_HANDLE {
                    self.copy_by_handle(cam, h)?;
                    continue;
                }
                self.sony_fetch(cam, true)?;
                last_check = Instant::now();
            }
        }
        Ok(())
    }

    /// Copy every shot waiting in camera memory (fixed handle 0xFFFFC001). The property
    /// ObjectInMemory (0xD215) counts them: > 0x8000 means one is ready (libgphoto2).
    /// A burst can sit there together, so keep fetching until the counter drops.
    /// `wait`: an event just announced a shot, give a slow body up to 3 s to report it.
    fn sony_fetch(&mut self, cam: &mut Camera<dyn Transport>, wait: bool) -> Result<()> {
        let h = SONY_SHOT_HANDLE;
        let mut fetched = 0;
        let mut exts: Vec<String> = Vec::new();
        let started = Instant::now();
        loop {
            let pending = self.sony_in_memory(cam)?;
            match pending {
                Some(n) if n > 0x8000 => {}
                Some(_) => {
                    // nothing (more) in memory: wait a little for a slow body, then stop
                    if wait && fetched == 0 && started.elapsed() < Duration::from_secs(3) {
                        std::thread::sleep(Duration::from_millis(150));
                        continue;
                    }
                    break;
                }
                // property not readable: one fetch per event, a second only for
                // the other half of RAW+JPEG
                None if fetched >= 2 || !wait => break,
                None => {}
            }
            let info = match cam.object_info(h) {
                Ok(i) => i,
                Err(e @ PtpError::Io(_)) => return Err(e),
                Err(e) => {
                    self.log.debug(format!("sony GetObjectInfo: {e}"));
                    break;
                }
            };
            let ext = Path::new(&info.filename)
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if pending.is_none() && exts.contains(&ext) {
                self.log.debug(format!("sony: {} looks like a repeat, stop", info.filename));
                break;
            }
            exts.push(ext);
            self.copy(cam, h, &info.filename, info.size as u64)?;
            fetched += 1;
            if fetched >= 50 {
                break;
            }
        }
        Ok(())
    }

    /// Sony ObjectInMemory (0xD215) from GetAllExtDevicePropInfo (0x9209), or None when
    /// it can't be read. The reply is a list of property descriptors; the entry we need
    /// starts with code 0xD215, data type 0x0004 (u16), then getset, isenabled, default
    /// u16 and current u16.
    fn sony_in_memory(&self, cam: &mut Camera<dyn Transport>) -> Result<Option<u16>> {
        let r = match cam.t.transact(OC_SONY_GET_ALL_EXT_DEVICE_PROP_INFO, &[], None, true) {
            Ok(r) if r.code == RC_OK => r,
            Ok(_) => return Ok(None),
            Err(e @ PtpError::Io(_)) => return Err(e),
            Err(_) => return Ok(None),
        };
        Ok(find_sony_u16_prop(&r.data, 0xD215))
    }

    // ---------------- Other cameras (standard PTP) ----------------

    fn watch_generic(&mut self, cam: &mut Camera<dyn Transport>) -> Result<()> {
        let mut known: HashSet<u32> = HashSet::new();
        let mut can_scan = true;
        match cam.object_handles() {
            Ok(h) => known.extend(h),
            Err(e @ PtpError::Io(_)) => return Err(e),
            Err(e) => {
                can_scan = false;
                self.log.debug(format!("GetObjectHandles not usable ({e}); relying on events only"));
            }
        }
        self.log.debug(format!("generic mode: {} objects on camera", known.len()));
        let mut last_scan = Instant::now();
        while !self.stopped() {
            if let Some(ev) = cam.t.poll_event(250)? {
                self.log.debug(format!("event 0x{:04X} {:08X?}", ev.code, ev.params));
                if ev.code == EC_OBJECT_ADDED {
                    if let Some(&h) = ev.params.first() {
                        if known.insert(h) {
                            self.copy_by_handle(cam, h)?;
                        }
                    }
                }
                continue;
            } else if !cam.t.needs_session() {
                // no event channel: just pace the polling below
                std::thread::sleep(Duration::from_millis(250));
            }
            // Fallback for cameras that do not send ObjectAdded: compare the file list.
            if can_scan && last_scan.elapsed() > Duration::from_secs(2) {
                last_scan = Instant::now();
                let now = match cam.object_handles() {
                    Ok(n) => n,
                    Err(e @ PtpError::Io(_)) => return Err(e),
                    Err(e) => {
                        can_scan = false;
                        self.log.debug(format!("GetObjectHandles failed ({e}); relying on events only"));
                        continue;
                    }
                };
                let mut new: Vec<u32> = now.iter().copied().filter(|h| !known.contains(h)).collect();
                new.sort_unstable();
                for h in new {
                    known.insert(h);
                    self.copy_by_handle(cam, h)?;
                }
            }
        }
        Ok(())
    }

    /// Returns Ok(true) when an object was found (copied or skipped on purpose).
    fn copy_by_handle(&mut self, cam: &mut Camera<dyn Transport>, h: u32) -> Result<bool> {
        let info = match cam.object_info(h) {
            Ok(i) => i,
            Err(e @ PtpError::Io(_)) => return Err(e),
            Err(e) => {
                self.log.debug(format!("GetObjectInfo 0x{h:08X} failed: {e}"));
                return Ok(false);
            }
        };
        if info.format == OFC_ASSOCIATION {
            return Ok(true);
        }
        self.copy(cam, h, &info.filename, info.size as u64)?;
        Ok(true)
    }

    // ---------------- Download ----------------

    fn copy(&mut self, cam: &mut Camera<dyn Transport>, handle: u32, name: &str, size: u64) -> Result<()> {
        let mut name = sanitize(name);
        if name.is_empty() {
            match cam.object_info(handle) {
                Ok(i) if i.format == OFC_ASSOCIATION => return Ok(()),
                Ok(i) => name = sanitize(&i.filename),
                Err(e) => self.log.debug(format!("GetObjectInfo failed: {e}")),
            }
            if name.is_empty() {
                name = format!("IMG_{handle:08X}.JPG");
            }
        }
        let kind = media::classify(Path::new(&name));
        if kind == Kind::Other {
            self.log.ui("info", format!("Dilewati (bukan foto): {name}"));
            return Ok(());
        }
        if kind == Kind::Raw && self.jpeg_only.load(Ordering::SeqCst) && !self.sony {
            self.log.debug(format!("{name}: RAW skipped (JPEG only)"));
            if !self.raw_only_only_warned {
                self.raw_only_only_warned = true;
                self.log.ui("info", "Mode JPEG saja: file RAW tidak disalin (tetap ada di kartu kamera).");
            }
            return Ok(());
        }
        let started = Instant::now();
        let data = {
            let mut tries = 0;
            loop {
                let res = match cam.t.transact(OC_GET_OBJECT, &[handle], None, true) {
                    Err(PtpError::Stall) => {
                        self.log.ui("warn", format!("Kamera menolak mengirim {name}"));
                        return Ok(());
                    }
                    other => other?,
                };
                match res {
                    r if r.code == RC_OK => break r.data,
                    r if r.code == RC_DEVICE_BUSY && tries < 50 => {
                        tries += 1;
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    r => {
                        self.log.ui("warn", format!("Gagal menyalin {name} (kode 0x{:04X})", r.code));
                        return Ok(());
                    }
                }
            }
        };
        if size > 0 && (data.len() as u64) < size {
            self.log.ui("warn", format!("{name}: hanya {} dari {size} byte diterima", data.len()));
        }
        let root = self.lib.root.clone();
        let path = match write_unique(&root, &name, &data) {
            Ok(Some(p)) => p,
            Ok(None) => {
                self.log.debug(format!("{name} already in folder with same size, skipped"));
                return Ok(());
            }
            Err(e) => {
                self.log.ui("error", format!("Tidak bisa menyimpan {name}: {e}"));
                return Ok(());
            }
        };
        let secs = started.elapsed().as_secs_f32();
        self.log.ui("ok", format!("Diterima {} ({}, {secs:.1} dtk)", file_name(&path), fmt_mb(data.len())));
        let lib = self.lib.clone();
        let len = data.len() as u64;
        self.rt.spawn(async move { lib.on_file(path, Some(len)).await });
        Ok(())
    }
}

/// Find a u16 Sony property's current value in a GetAllExtDevicePropInfo reply.
pub fn find_sony_u16_prop(data: &[u8], code: u16) -> Option<u16> {
    let pat = [code as u8, (code >> 8) as u8, 0x04, 0x00];
    // skip the 8-byte header (entry count + reserved)
    let start = 8.min(data.len());
    let pos = data[start..].windows(4).position(|w| w == pat)? + start;
    let cur = pos + 6 + 2;
    data.get(cur..cur + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

fn fmt_mb(n: usize) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    } else {
        format!("{} KB", n / 1024)
    }
}

/// Keep only a plain file name (no folders, no characters Windows rejects).
pub fn sanitize(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    base.chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .to_string()
}

/// Write `data` as `dir/name`. If a file with that name exists: same size -> None (already
/// copied), otherwise use name_1, name_2, ... Writes to a temp file first.
pub fn write_unique(dir: &Path, name: &str, data: &[u8]) -> std::io::Result<Option<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let mut target = dir.join(name);
    let mut i = 1;
    while let Ok(md) = std::fs::metadata(&target) {
        if md.len() == data.len() as u64 {
            return Ok(None);
        }
        target = dir.join(format!("{stem}_{i}{ext}"));
        i += 1;
    }
    let tmp = dir.join(format!(".{}.part", file_name(&target)));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, &target)?;
    Ok(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ptp::usb::{sim::SimCamera, UsbTransport};

    struct Collect(Mutex<Vec<(String, serde_json::Value)>>);
    impl Sink for Collect {
        fn emit(&self, event: &str, payload: serde_json::Value) {
            self.0.lock().unwrap().push((event.to_string(), payload));
        }
    }

    struct SimBackend {
        cam: SimCamera,
        given: bool,
    }
    impl Backend for SimBackend {
        fn find(&mut self, _log: &Logger) -> Option<(Box<dyn Transport>, String)> {
            if self.given || self.cam.st.lock().unwrap().unplugged {
                return None;
            }
            self.given = true;
            Some((Box::new(UsbTransport::new(self.cam.clone())), "sim".into()))
        }
    }

    fn tiny_jpeg() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([200, 100, 50]));
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn wait_for(pred: impl Fn() -> bool, secs: u64) -> bool {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        pred()
    }

    fn run_case(canon: bool) {
        run_cam(if canon { SimCamera::new(true) } else { SimCamera::new(false) }, canon)
    }

    #[test]
    fn sony_pc_remote_flow() {
        run_cam(SimCamera::new_sony(), false)
    }

    fn run_cam(cam: SimCamera, canon: bool) {
        let sony = cam.st.lock().unwrap().sony;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("mt-test-{}-{}-{}", canon, sony, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sink = Arc::new(Collect(Mutex::new(Vec::new())));
        let sink_dyn: Arc<dyn Sink> = sink.clone();
        let lib = Library::new(dir.clone(), sink_dyn.clone()).unwrap();
        // a photo already on the card before connecting must NOT be copied
        cam.shoot("OLD_0001.JPG", tiny_jpeg());
        let t = Tether::start(Box::new(SimBackend { cam: cam.clone(), given: false }), lib.clone(), sink_dyn, rt.handle().clone());
        assert!(wait_for(|| t.camera.lock().unwrap().is_some(), 5), "camera never connected");
        if canon {
            // wait for the initial event drain and setup
            assert!(wait_for(|| cam.st.lock().unwrap().capture_dest == 1, 8), "capture destination never set to card");
            std::thread::sleep(Duration::from_millis(300));
            let st = cam.st.lock().unwrap();
            assert_eq!(st.event_mode, 1);
            assert_eq!(st.capture_dest, 1, "must keep photos on the card (1), never the computer (4)");
        }
        if sony {
            assert!(wait_for(|| cam.st.lock().unwrap().sony_handshake == vec![1, 2, 3], 3), "sony handshake");
        }
        cam.shoot("IMG_0002.JPG", tiny_jpeg());
        cam.shoot("IMG_0002.CR3", b"not really raw".to_vec());
        if !sony {
            cam.shoot("MVI_0003.MP4", vec![0u8; 100]);
        }
        assert!(wait_for(|| lib.photos().len() == 1 && lib.photos()[0].raw_path.is_some() && lib.photos()[0].jpeg_path.is_some(), 8), "photo not processed: {:?}", lib.photos());
        assert!(dir.join("IMG_0002.JPG").exists());
        assert!(dir.join("IMG_0002.CR3").exists());
        assert!(!dir.join("OLD_0001.JPG").exists());
        // no repeated fetches (a6000 serves the last image again under a new name)
        std::thread::sleep(Duration::from_millis(500));
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.path().is_file()).map(|e| e.file_name()).collect();
        assert_eq!(files.len(), 3, "expected JPG + CR3 + log, got {files:?}");
        assert!(!dir.join("MVI_0003.MP4").exists());
        let p = &lib.photos()[0];
        assert_eq!(p.name, "IMG_0002.JPG");
        assert!(p.thumb.is_some());
        // unplug -> disconnected event
        cam.st.lock().unwrap().unplugged = true;
        assert!(wait_for(|| t.camera.lock().unwrap().is_none(), 5));
        t.stop();
        let events = sink.0.lock().unwrap();
        assert!(events.iter().any(|(e, p)| e == "camera" && p["connected"] == true));
        assert!(events.iter().any(|(e, p)| e == "camera" && p["connected"] == false));
        if sony {
            assert_eq!(cam.st.lock().unwrap().sony_repeat, 0, "fetched a repeat");
        }
        assert!(dir.join(LOG_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn canon_eos_flow() {
        run_case(true);
    }

    #[test]
    fn generic_ptp_flow() {
        run_case(false);
    }

    #[test]
    fn sony_burst_with_one_event() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("mt-burst-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sink: Arc<dyn Sink> = Arc::new(Collect(Mutex::new(Vec::new())));
        let lib = Library::new(dir.clone(), sink.clone()).unwrap();
        let cam = SimCamera::new_sony();
        let t = Tether::start(Box::new(SimBackend { cam: cam.clone(), given: false }), lib.clone(), sink, rt.handle().clone());
        assert!(wait_for(|| cam.st.lock().unwrap().sony_handshake.len() == 3, 5));
        // 4 shots of the same scene (same size), announced by a single event
        for i in 1..=4 {
            cam.shoot(&format!("DSC0000{i}.JPG"), tiny_jpeg());
        }
        {
            let mut st = cam.st.lock().unwrap();
            st.std_events.truncate(1);
        }
        assert!(wait_for(|| (1..=4).all(|i| dir.join(format!("DSC0000{i}.JPG")).exists()), 8), "burst not copied");
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(cam.st.lock().unwrap().sony_repeat, 0, "fetched a repeat");
        t.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jpeg_only_skips_raw() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("mt-jpeg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sink: Arc<dyn Sink> = Arc::new(Collect(Mutex::new(Vec::new())));
        let lib = Library::new(dir.clone(), sink.clone()).unwrap();
        let cam = SimCamera::new(true);
        let t = Tether::start(Box::new(SimBackend { cam: cam.clone(), given: false }), lib.clone(), sink, rt.handle().clone());
        t.jpeg_only.store(true, Ordering::SeqCst);
        assert!(wait_for(|| cam.st.lock().unwrap().capture_dest == 1, 8));
        std::thread::sleep(Duration::from_millis(300));
        cam.shoot("IMG_0009.CR3", b"raw".to_vec());
        cam.shoot("IMG_0009.JPG", tiny_jpeg());
        assert!(wait_for(|| dir.join("IMG_0009.JPG").exists(), 5));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!dir.join("IMG_0009.CR3").exists());
        t.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sony_prop_scan() {
        let mut d = vec![0u8; 8];
        d.extend_from_slice(&[0x15, 0xD2, 0x04, 0x00, 0, 1, 0, 0, 0x01, 0x80]);
        assert_eq!(find_sony_u16_prop(&d, 0xD215), Some(0x8001));
        assert_eq!(find_sony_u16_prop(&d[..12], 0xD215), None);
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("mt-uniq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(write_unique(&dir, "A.JPG", b"123").unwrap(), Some(dir.join("A.JPG")));
        assert_eq!(write_unique(&dir, "A.JPG", b"123").unwrap(), None);
        assert_eq!(write_unique(&dir, "A.JPG", b"1234").unwrap(), Some(dir.join("A_1.JPG")));
        assert_eq!(sanitize("DCIM/100CANON/IMG_1.CR3"), "IMG_1.CR3");
        assert_eq!(sanitize("..\\x:y.jpg"), "xy.jpg");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
