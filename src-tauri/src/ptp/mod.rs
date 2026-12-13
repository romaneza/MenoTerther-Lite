//! Minimal PTP (ISO 15740) client: just what a "watch the camera and copy new photos"
//! tether needs. The transport (USB bulk pipes via libusb, or Windows WPD) is abstracted
//! behind [`Transport`] so the logic above it is the same on every OS and can be tested
//! against a simulated camera.

pub mod canon;
pub mod usb;

use std::fmt;

// ---- Operation codes ----
pub const OC_GET_DEVICE_INFO: u16 = 0x1001;
pub const OC_OPEN_SESSION: u16 = 0x1002;
pub const OC_CLOSE_SESSION: u16 = 0x1003;
pub const OC_GET_STORAGE_IDS: u16 = 0x1004;
pub const OC_GET_OBJECT_HANDLES: u16 = 0x1007;
pub const OC_GET_OBJECT_INFO: u16 = 0x1008;
pub const OC_GET_OBJECT: u16 = 0x1009;
pub const OC_GET_PARTIAL_OBJECT: u16 = 0x101B;

// Canon EOS vendor operations
pub const OC_CANON_EOS_SET_DEVICE_PROP_VALUE_EX: u16 = 0x9110;
pub const OC_CANON_EOS_SET_REMOTE_MODE: u16 = 0x9114;
pub const OC_CANON_EOS_SET_EVENT_MODE: u16 = 0x9115;
pub const OC_CANON_EOS_GET_EVENT: u16 = 0x9116;
pub const OC_CANON_EOS_TRANSFER_COMPLETE: u16 = 0x9117;
pub const OC_CANON_EOS_PC_HDD_CAPACITY: u16 = 0x911A;
pub const OC_CANON_EOS_SET_REQUEST_OLC_INFO_GROUP: u16 = 0x913D;

// Sony vendor operations ("PC Remote" mode)
pub const OC_SONY_SDIO_CONNECT: u16 = 0x9201;
pub const OC_SONY_GET_EXT_DEVICE_INFO: u16 = 0x9202;
pub const OC_SONY_GET_ALL_EXT_DEVICE_PROP_INFO: u16 = 0x9209;
pub const EC_SONY_OBJECT_ADDED: u16 = 0xC201;
/// Sony keeps a shot taken in PC Remote mode under this fixed handle until it is fetched.
pub const SONY_SHOT_HANDLE: u32 = 0xFFFF_C001;
pub const VENDOR_SONY: u32 = 0x11;

// ---- Response codes ----
pub const RC_OK: u16 = 0x2001;
pub const RC_DEVICE_BUSY: u16 = 0x2019;
pub const RC_SESSION_ALREADY_OPEN: u16 = 0x201E;

// ---- Event codes ----
pub const EC_OBJECT_ADDED: u16 = 0x4002;
pub const EC_STORE_ADDED: u16 = 0x4004;

// ---- Object formats ----
pub const OFC_ASSOCIATION: u16 = 0x3001;

// Canon EOS device property: where shots are stored.
pub const DPC_CANON_EOS_CAPTURE_DESTINATION: u32 = 0xD11C;
/// CaptureDestination value meaning "the computer" (libgphoto2 PTP_CANON_EOS_CAPTUREDEST_HD).
pub const CANON_EOS_CAPTUREDEST_PC: u32 = 4;

pub const VENDOR_CANON: u32 = 11;

#[derive(Debug)]
pub enum PtpError {
    /// The camera answered with a non-OK response code.
    Response(u16, u16),
    /// USB/WPD level failure (unplugged, timeout, ...).
    Io(String),
    /// Malformed data from the camera.
    Protocol(String),
    /// The camera stalled the USB pipe: it refused this operation (pipe has been reset).
    Stall,
}

impl fmt::Display for PtpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PtpError::Response(op, rc) => write!(f, "kamera menolak perintah 0x{op:04X} (kode 0x{rc:04X})"),
            PtpError::Io(s) => write!(f, "koneksi USB: {s}"),
            PtpError::Protocol(s) => write!(f, "data PTP tidak valid: {s}"),
            PtpError::Stall => write!(f, "kamera menolak perintah (USB stall)"),
        }
    }
}

impl std::error::Error for PtpError {}

pub type Result<T> = std::result::Result<T, PtpError>;

#[derive(Debug, Clone, Default)]
pub struct Response {
    pub code: u16,
    pub params: Vec<u32>,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub code: u16,
    pub params: Vec<u32>,
}

/// One way of talking PTP to a camera.
pub trait Transport: Send {
    /// Run one operation. `data_out` is sent as the data phase (camera <- host).
    /// When `data_in` is true the camera is expected to send a data phase back.
    fn transact(&mut self, op: u16, params: &[u32], data_out: Option<&[u8]>, data_in: bool) -> Result<Response>;

    /// Wait up to `timeout_ms` for an asynchronous PTP event (USB interrupt endpoint).
    /// Transports without an event channel return Ok(None).
    fn poll_event(&mut self, _timeout_ms: u64) -> Result<Option<Event>> {
        Ok(None)
    }

    /// Whether the host must open the PTP session itself (false for WPD, where the
    /// Windows driver already owns the session).
    fn needs_session(&self) -> bool {
        true
    }

    /// Human readable name of the transport, for logs.
    fn kind(&self) -> &'static str;
}

/// Convenience wrappers on top of a transport.
pub struct Camera<T: Transport + ?Sized> {
    pub t: Box<T>,
}

impl<T: Transport + ?Sized> Camera<T> {
    pub fn new(t: Box<T>) -> Self {
        Self { t }
    }

    /// Run an operation and fail on any response other than OK.
    pub fn op(&mut self, op: u16, params: &[u32]) -> Result<Response> {
        let r = self.t.transact(op, params, None, false)?;
        check(op, r)
    }

    pub fn op_in(&mut self, op: u16, params: &[u32]) -> Result<Response> {
        let r = self.t.transact(op, params, None, true)?;
        check(op, r)
    }

    pub fn op_out(&mut self, op: u16, params: &[u32], data: &[u8]) -> Result<Response> {
        let r = self.t.transact(op, params, Some(data), false)?;
        check(op, r)
    }

    pub fn open_session(&mut self) -> Result<()> {
        if !self.t.needs_session() {
            return Ok(());
        }
        match self.t.transact(OC_OPEN_SESSION, &[1], None, false)? {
            r if r.code == RC_OK || r.code == RC_SESSION_ALREADY_OPEN => Ok(()),
            r => Err(PtpError::Response(OC_OPEN_SESSION, r.code)),
        }
    }

    pub fn close_session(&mut self) {
        if self.t.needs_session() {
            let _ = self.t.transact(OC_CLOSE_SESSION, &[], None, false);
        }
    }

    pub fn device_info(&mut self) -> Result<DeviceInfo> {
        let r = self.op_in(OC_GET_DEVICE_INFO, &[])?;
        DeviceInfo::parse(&r.data)
    }

    pub fn object_info(&mut self, handle: u32) -> Result<ObjectInfo> {
        let r = self.op_in(OC_GET_OBJECT_INFO, &[handle])?;
        ObjectInfo::parse(&r.data)
    }

    pub fn object_handles(&mut self) -> Result<Vec<u32>> {
        let r = self.op_in(OC_GET_OBJECT_HANDLES, &[0xFFFF_FFFF, 0, 0])?;
        let mut rd = Reader::new(&r.data);
        rd.u32_array()
    }

    pub fn get_object(&mut self, handle: u32) -> Result<Vec<u8>> {
        Ok(self.op_in(OC_GET_OBJECT, &[handle])?.data)
    }
}

fn check(op: u16, r: Response) -> Result<Response> {
    if r.code == RC_OK {
        Ok(r)
    } else {
        Err(PtpError::Response(op, r.code))
    }
}

// ---------------- Datasets ----------------

#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub vendor_ext_id: u32,
    pub vendor_ext_desc: String,
    pub operations: Vec<u16>,
    pub events: Vec<u16>,
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
}

impl DeviceInfo {
    pub fn parse(d: &[u8]) -> Result<Self> {
        let mut r = Reader::new(d);
        let _std_version = r.u16()?;
        let vendor_ext_id = r.u32()?;
        let _vendor_ext_version = r.u16()?;
        let vendor_ext_desc = r.string()?;
        let _functional_mode = r.u16()?;
        let operations = r.u16_array()?;
        let events = r.u16_array()?;
        let _props = r.u16_array()?;
        let _capture_formats = r.u16_array()?;
        let _image_formats = r.u16_array()?;
        let manufacturer = r.string()?;
        let model = r.string()?;
        let _device_version = r.string().unwrap_or_default();
        let serial = r.string().unwrap_or_default();
        Ok(Self { vendor_ext_id, vendor_ext_desc, operations, events, manufacturer, model, serial })
    }

    pub fn supports(&self, op: u16) -> bool {
        self.operations.contains(&op)
    }

    pub fn is_canon_eos(&self) -> bool {
        let canon = self.vendor_ext_id == VENDOR_CANON || self.manufacturer.to_lowercase().contains("canon");
        canon && self.supports(OC_CANON_EOS_GET_EVENT)
    }

    pub fn is_sony_remote(&self) -> bool {
        let sony = self.vendor_ext_id == VENDOR_SONY || self.manufacturer.to_lowercase().contains("sony");
        // Some bodies only list the Sony operations after the handshake.
        sony && (self.supports(OC_SONY_SDIO_CONNECT) || self.vendor_ext_id == VENDOR_SONY || self.operations.iter().any(|o| *o >= 0x9200 && *o < 0x9300) || self.manufacturer.to_lowercase().contains("sony"))
    }

    /// "Canon EOS R5" (avoids "Canon Inc. Canon EOS R5").
    pub fn display_name(&self) -> String {
        let model = self.model.trim();
        let make = self.manufacturer.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
        if model.is_empty() {
            return self.manufacturer.trim().to_string();
        }
        if make.is_empty() || model.to_lowercase().starts_with(&make.to_lowercase()) {
            model.to_string()
        } else {
            format!("{make} {model}")
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ObjectInfo {
    pub storage_id: u32,
    pub format: u16,
    pub size: u32,
    pub parent: u32,
    pub filename: String,
}

impl ObjectInfo {
    pub fn parse(d: &[u8]) -> Result<Self> {
        let mut r = Reader::new(d);
        let storage_id = r.u32()?;
        let format = r.u16()?;
        let _protection = r.u16()?;
        let size = r.u32()?;
        r.skip(2 + 4 + 4 + 4 + 4 + 4 + 4)?; // thumb fmt/size/w/h, image w/h/depth
        let parent = r.u32()?;
        r.skip(2 + 4 + 4)?; // association type/desc, sequence number
        let filename = r.string()?;
        Ok(Self { storage_id, format, size, parent, filename })
    }
}

// ---------------- Little-endian reader / writer ----------------

pub struct Reader<'a> {
    d: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        Self { d, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.d.len() {
            return Err(PtpError::Protocol(format!("data terlalu pendek ({} < {})", self.d.len(), self.pos + n)));
        }
        let s = &self.d[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn u16_array(&mut self) -> Result<Vec<u16>> {
        let n = self.u32()? as usize;
        if n > 100_000 {
            return Err(PtpError::Protocol("array terlalu besar".into()));
        }
        (0..n).map(|_| self.u16()).collect()
    }
    pub fn u32_array(&mut self) -> Result<Vec<u32>> {
        let n = self.u32()? as usize;
        if n > 10_000_000 {
            return Err(PtpError::Protocol("array terlalu besar".into()));
        }
        (0..n).map(|_| self.u32()).collect()
    }
    /// PTP string: u8 char count (including the terminating NUL), then UTF-16LE.
    pub fn string(&mut self) -> Result<String> {
        let n = self.u8()? as usize;
        let mut units = Vec::with_capacity(n);
        for _ in 0..n {
            units.push(self.u16()?);
        }
        while units.last() == Some(&0) {
            units.pop();
        }
        Ok(String::from_utf16_lossy(&units))
    }
}

pub fn put_u16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
pub fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
pub fn put_string(v: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        v.push(0);
        return;
    }
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    v.push(units.len() as u8);
    for u in units {
        put_u16(v, u);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_roundtrip() {
        let mut v = Vec::new();
        put_string(&mut v, "IMG_0001.CR3");
        put_string(&mut v, "");
        let mut r = Reader::new(&v);
        assert_eq!(r.string().unwrap(), "IMG_0001.CR3");
        assert_eq!(r.string().unwrap(), "");
    }

    #[test]
    fn display_name() {
        let d = DeviceInfo { manufacturer: "Canon Inc.".into(), model: "Canon EOS R5".into(), ..Default::default() };
        assert_eq!(d.display_name(), "Canon EOS R5");
        let d = DeviceInfo { manufacturer: "Canon.Inc".into(), model: "Canon EOS R6m2".into(), ..Default::default() };
        assert_eq!(d.display_name(), "Canon EOS R6m2");
        let d = DeviceInfo { manufacturer: "Nikon Corporation".into(), model: "Z 6_2".into(), ..Default::default() };
        assert_eq!(d.display_name(), "Nikon Z 6_2");
    }
}
