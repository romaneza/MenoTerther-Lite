//! macOS (and Linux) backend: talks to the camera's PTP interface directly with libusb.
//!
//! On macOS the system's own camera helper (PTPCamera on Catalina..Monterey, ptpcamerad on
//! newer systems) grabs every camera as soon as it is plugged in, which blocks libusb.
//! Like gphoto2 users do by hand, we stop that helper right before claiming the camera.

use crate::ptp::usb::{Pipe, UsbTransport};
use crate::ptp::{PtpError, Result, Transport};
use crate::tether::{Backend, Logger};
use rusb::{Direction, GlobalContext, TransferType, UsbContext};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const CLASS_STILL_IMAGE: u8 = 6;

pub struct UsbBackend {
    /// When we last complained about a device we could not open (avoid log spam).
    warned: HashMap<(u8, u8), Instant>,
}

impl UsbBackend {
    pub fn new() -> Self {
        Self { warned: HashMap::new() }
    }
}

struct Endpoints {
    iface: u8,
    alt: u8,
    bulk_in: u8,
    bulk_out: u8,
    int_in: Option<u8>,
    max_packet_out: usize,
}

fn find_ptp_interface(dev: &rusb::Device<GlobalContext>) -> Option<Endpoints> {
    let cfg = dev.active_config_descriptor().or_else(|_| dev.config_descriptor(0)).ok()?;
    for iface in cfg.interfaces() {
        for alt in iface.descriptors() {
            if alt.class_code() != CLASS_STILL_IMAGE {
                continue;
            }
            let mut e = Endpoints {
                iface: alt.interface_number(),
                alt: alt.setting_number(),
                bulk_in: 0,
                bulk_out: 0,
                int_in: None,
                max_packet_out: 512,
            };
            for ep in alt.endpoint_descriptors() {
                match (ep.transfer_type(), ep.direction()) {
                    (TransferType::Bulk, Direction::In) => e.bulk_in = ep.address(),
                    (TransferType::Bulk, Direction::Out) => {
                        e.bulk_out = ep.address();
                        e.max_packet_out = (ep.max_packet_size() & 0x7FF) as usize;
                    }
                    (TransferType::Interrupt, Direction::In) => e.int_in = Some(ep.address()),
                    _ => {}
                }
            }
            if e.bulk_in != 0 && e.bulk_out != 0 {
                return Some(e);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn stop_system_camera_helper(log: &Logger) {
    for name in ["PTPCamera", "ptpcamerad"] {
        let ok = std::process::Command::new("/usr/bin/killall")
            .args(["-9", name])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            log.debug(format!("stopped macOS helper {name}"));
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn stop_system_camera_helper(_log: &Logger) {}

impl Backend for UsbBackend {
    fn find(&mut self, log: &Logger) -> Option<(Box<dyn Transport>, String)> {
        let devices = GlobalContext::default().devices().ok()?;
        for dev in devices.iter() {
            let Some(ep) = find_ptp_interface(&dev) else { continue };
            let key = (dev.bus_number(), dev.address());
            let desc = dev.device_descriptor().ok();
            let label = desc
                .as_ref()
                .map(|d| format!("USB {:04x}:{:04x}", d.vendor_id(), d.product_id()))
                .unwrap_or_else(|| "USB camera".into());
            match open(&dev, &ep, log) {
                Ok(handle) => {
                    let product = desc
                        .as_ref()
                        .and_then(|d| handle.read_product_string_ascii(d).ok())
                        .unwrap_or_default();
                    let label = if product.is_empty() { label } else { format!("{product} ({label})") };
                    let pipe = RusbPipe { h: handle, ep };
                    return Some((Box::new(UsbTransport::new(pipe)), label));
                }
                Err(e) => {
                    let recent = self.warned.get(&key).is_some_and(|t| t.elapsed() < Duration::from_secs(60));
                    if !recent {
                        self.warned.insert(key, Instant::now());
                        let hint = if cfg!(target_os = "macos") {
                            " Tutup aplikasi Photos / Image Capture / Lightroom / EOS Utility lalu cabut-colok kabel."
                        } else {
                            " Tutup aplikasi lain yang memakai kamera."
                        };
                        log.ui("warn", format!("Kamera terdeteksi tapi sedang dipakai aplikasi lain ({e}).{hint}"));
                    }
                }
            }
        }
        None
    }
}

fn open(dev: &rusb::Device<GlobalContext>, ep: &Endpoints, log: &Logger) -> std::result::Result<rusb::DeviceHandle<GlobalContext>, rusb::Error> {
    let mut last = rusb::Error::Other;
    for attempt in 0..6 {
        if attempt > 0 || cfg!(target_os = "macos") {
            stop_system_camera_helper(log);
            std::thread::sleep(Duration::from_millis(if attempt == 0 { 150 } else { 400 }));
        }
        let h = match dev.open() {
            Ok(h) => h,
            Err(e) => {
                log.debug(format!("open attempt {attempt}: {e}"));
                last = e;
                continue;
            }
        };
        let _ = h.set_auto_detach_kernel_driver(true);
        match h.claim_interface(ep.iface) {
            Ok(()) => {
                if ep.alt != 0 {
                    let _ = h.set_alternate_setting(ep.iface, ep.alt);
                }
                let _ = h.clear_halt(ep.bulk_in);
                let _ = h.clear_halt(ep.bulk_out);
                return Ok(h);
            }
            Err(e) => {
                log.debug(format!("claim attempt {attempt}: {e}"));
                last = e;
            }
        }
    }
    Err(last)
}

struct RusbPipe {
    h: rusb::DeviceHandle<GlobalContext>,
    ep: Endpoints,
}

impl Drop for RusbPipe {
    fn drop(&mut self) {
        let _ = self.h.release_interface(self.ep.iface);
    }
}

fn io(e: rusb::Error) -> PtpError {
    PtpError::Io(e.to_string())
}

impl RusbPipe {
    /// A stalled endpoint means the camera refused the operation. Clear the halt so the
    /// session can continue, and report it as a refusal instead of a lost connection.
    fn map(&self, e: rusb::Error) -> PtpError {
        if e == rusb::Error::Pipe {
            let _ = self.h.clear_halt(self.ep.bulk_in);
            let _ = self.h.clear_halt(self.ep.bulk_out);
            PtpError::Stall
        } else {
            io(e)
        }
    }
}

impl Pipe for RusbPipe {
    fn bulk_out(&mut self, data: &[u8], timeout_ms: u64) -> Result<usize> {
        self.h.write_bulk(self.ep.bulk_out, data, Duration::from_millis(timeout_ms)).map_err(|e| self.map(e))
    }

    fn bulk_in(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<usize> {
        self.h.read_bulk(self.ep.bulk_in, buf, Duration::from_millis(timeout_ms)).map_err(|e| self.map(e))
    }

    fn interrupt_in(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<Option<usize>> {
        let Some(ep) = self.ep.int_in else {
            std::thread::sleep(Duration::from_millis(timeout_ms));
            return Ok(None);
        };
        match self.h.read_interrupt(ep, buf, Duration::from_millis(timeout_ms)) {
            Ok(n) => Ok(Some(n)),
            Err(rusb::Error::Timeout) => Ok(None),
            Err(rusb::Error::Pipe) => {
                // Interrupt pipe stalled: clear it and treat as "no event".
                let _ = self.h.clear_halt(ep);
                Ok(None)
            }
            Err(e) => Err(io(e)),
        }
    }

    fn max_packet_out(&self) -> usize {
        self.ep.max_packet_out
    }
}
