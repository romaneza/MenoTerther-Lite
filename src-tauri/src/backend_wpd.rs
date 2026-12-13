//! Windows backend: Windows Portable Devices (WPD).
//!
//! Cameras on Windows are owned by the built-in PTP/MTP driver, so raw USB access would
//! need a driver swap (Zadig) that breaks Explorer. Instead we send PTP operations through
//! the driver with the WPD "MTP extension" commands, which pass vendor operations (like
//! Canon's GetEvent) straight to the camera. The driver already holds the PTP session.

use crate::ptp::{PtpError, Response, Result, Transport};
use crate::tether::{Backend, Logger};
use std::collections::HashSet;
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Devices::PortableDevices::*;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;

const READ_CHUNK: u32 = 1024 * 1024;
const CAMERA_BRANDS: [&str; 8] = ["canon", "nikon", "sony", "fuji", "panasonic", "olympus", "om digital", "leica"];

fn werr(e: windows::core::Error) -> PtpError {
    PtpError::Io(format!("{} (0x{:08X})", e.message(), e.code().0 as u32))
}

pub struct WpdBackend {
    com_ready: bool,
    /// Devices that are not cameras (phones, players): don't reopen them every scan.
    ignored: HashSet<String>,
    warned: HashSet<String>,
}

impl WpdBackend {
    pub fn new() -> Self {
        Self { com_ready: false, ignored: HashSet::new(), warned: HashSet::new() }
    }
}

unsafe fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

unsafe fn new_values() -> windows::core::Result<IPortableDeviceValues> {
    CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER)
}

unsafe fn client_info() -> windows::core::Result<IPortableDeviceValues> {
    let v = new_values()?;
    let name = HSTRING::from("MenoTether lite");
    v.SetStringValue(&WPD_CLIENT_NAME, PCWSTR(name.as_ptr()))?;
    v.SetUnsignedIntegerValue(&WPD_CLIENT_MAJOR_VERSION, 0)?;
    v.SetUnsignedIntegerValue(&WPD_CLIENT_MINOR_VERSION, 1)?;
    v.SetUnsignedIntegerValue(&WPD_CLIENT_REVISION, 0)?;
    // SECURITY_IMPERSONATION
    v.SetUnsignedIntegerValue(&WPD_CLIENT_SECURITY_QUALITY_OF_SERVICE, 0x0002_0000)?;
    Ok(v)
}

struct DevProps {
    protocol: String,
    dtype: u32,
    manufacturer: String,
    model: String,
    friendly: String,
}

unsafe fn device_props(dev: &IPortableDevice) -> windows::core::Result<DevProps> {
    let content = dev.Content()?;
    let props = content.Properties()?;
    let keys: IPortableDeviceKeyCollection = CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER)?;
    for k in [WPD_DEVICE_PROTOCOL, WPD_DEVICE_TYPE, WPD_DEVICE_MANUFACTURER, WPD_DEVICE_MODEL, WPD_DEVICE_FRIENDLY_NAME] {
        keys.Add(&k)?;
    }
    let v = props.GetValues(WPD_DEVICE_OBJECT_ID, &keys)?;
    let s = |k: &PROPERTYKEY| v.GetStringValue(k).map(|p| take_pwstr(p)).unwrap_or_default();
    Ok(DevProps {
        protocol: s(&WPD_DEVICE_PROTOCOL),
        dtype: v.GetUnsignedIntegerValue(&WPD_DEVICE_TYPE).unwrap_or(0),
        manufacturer: s(&WPD_DEVICE_MANUFACTURER),
        model: s(&WPD_DEVICE_MODEL),
        friendly: s(&WPD_DEVICE_FRIENDLY_NAME),
    })
}

impl Backend for WpdBackend {
    fn find(&mut self, log: &Logger) -> Option<(Box<dyn Transport>, String)> {
        unsafe {
            if !self.com_ready {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                self.com_ready = true;
            }
            let mgr: IPortableDeviceManager = match CoCreateInstance(&PortableDeviceManager, None, CLSCTX_INPROC_SERVER) {
                Ok(m) => m,
                Err(e) => {
                    log.debug(format!("PortableDeviceManager: {e}"));
                    return None;
                }
            };
            let _ = mgr.RefreshDeviceList();
            let mut n = 0u32;
            if mgr.GetDevices(std::ptr::null_mut(), &mut n).is_err() || n == 0 {
                return None;
            }
            let mut ids = vec![PWSTR::null(); n as usize];
            if mgr.GetDevices(ids.as_mut_ptr(), &mut n).is_err() {
                return None;
            }
            let ids: Vec<String> = ids.into_iter().take(n as usize).map(|p| take_pwstr(p)).collect();
            for id in ids {
                if self.ignored.contains(&id) {
                    continue;
                }
                let dev: IPortableDevice = match CoCreateInstance(&PortableDeviceFTM, None, CLSCTX_INPROC_SERVER) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                let Ok(info) = client_info() else { continue };
                let hid = HSTRING::from(id.as_str());
                if let Err(e) = dev.Open(PCWSTR(hid.as_ptr()), &info) {
                    if self.warned.insert(id.clone()) {
                        log.debug(format!("open {id}: {e}"));
                    }
                    continue;
                }
                let p = match device_props(&dev) {
                    Ok(p) => p,
                    Err(e) => {
                        log.debug(format!("props {id}: {e}"));
                        let _ = dev.Close();
                        continue;
                    }
                };
                let proto = p.protocol.to_uppercase();
                let maker = p.manufacturer.to_lowercase();
                let is_ptp = proto.contains("PTP");
                let is_mtp = proto.contains("MTP");
                let camera_like = p.dtype == WPD_DEVICE_TYPE_CAMERA.0 as u32 || CAMERA_BRANDS.iter().any(|b| maker.contains(b));
                log.debug(format!(
                    "WPD device {:?}: protocol={:?} type={} maker={:?} model={:?}",
                    p.friendly, p.protocol, p.dtype, p.manufacturer, p.model
                ));
                if !(is_ptp || (is_mtp && camera_like)) {
                    self.ignored.insert(id);
                    let _ = dev.Close();
                    continue;
                }
                let label = if p.model.is_empty() { p.friendly.clone() } else { format!("{} {}", p.manufacturer, p.model) };
                return Some((Box::new(WpdTransport { dev }), label));
            }
            None
        }
    }
}

struct WpdTransport {
    dev: IPortableDevice,
}

// The device object is created with the free-threaded marshaller in the MTA and only used
// from the tether worker thread.
unsafe impl Send for WpdTransport {}

impl Drop for WpdTransport {
    fn drop(&mut self) {
        unsafe {
            let _ = self.dev.Close();
        }
    }
}

impl WpdTransport {
    unsafe fn command(&self, cmd: &PROPERTYKEY) -> windows::core::Result<IPortableDeviceValues> {
        let v = new_values()?;
        v.SetGuidValue(&WPD_PROPERTY_COMMON_COMMAND_CATEGORY, &cmd.fmtid)?;
        v.SetUnsignedIntegerValue(&WPD_PROPERTY_COMMON_COMMAND_ID, cmd.pid)?;
        Ok(v)
    }

    unsafe fn send(&self, v: &IPortableDeviceValues) -> windows::core::Result<IPortableDeviceValues> {
        let r = self.dev.SendCommand(0, v)?;
        if let Ok(hr) = r.GetErrorValue(&WPD_PROPERTY_COMMON_HRESULT) {
            hr.ok()?;
        }
        Ok(r)
    }

    unsafe fn op_command(&self, cmd: &PROPERTYKEY, op: u16, params: &[u32]) -> windows::core::Result<IPortableDeviceValues> {
        let v = self.command(cmd)?;
        v.SetUnsignedIntegerValue(&WPD_PROPERTY_MTP_EXT_OPERATION_CODE, op as u32)?;
        let coll: IPortableDevicePropVariantCollection =
            CoCreateInstance(&PortableDevicePropVariantCollection, None, CLSCTX_INPROC_SERVER)?;
        for p in params {
            let pv = PROPVARIANT::from(*p);
            coll.Add(&pv)?;
        }
        v.SetIPortableDevicePropVariantCollectionValue(&WPD_PROPERTY_MTP_EXT_OPERATION_PARAMS, &coll)?;
        Ok(v)
    }

    unsafe fn response(r: &IPortableDeviceValues) -> (u16, Vec<u32>) {
        let code = r.GetUnsignedIntegerValue(&WPD_PROPERTY_MTP_EXT_RESPONSE_CODE).unwrap_or(0) as u16;
        let mut params = Vec::new();
        if let Ok(c) = r.GetIPortableDevicePropVariantCollectionValue(&WPD_PROPERTY_MTP_EXT_RESPONSE_PARAMS) {
            let mut n = 0u32;
            if c.GetCount(&mut n).is_ok() {
                for i in 0..n {
                    let mut pv = PROPVARIANT::default();
                    if c.GetAt(i, &mut pv).is_ok() {
                        params.push(u32::try_from(&pv).unwrap_or(0));
                    }
                }
            }
        }
        (code, params)
    }

    unsafe fn context(r: &IPortableDeviceValues) -> windows::core::Result<HSTRING> {
        let p = r.GetStringValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_CONTEXT)?;
        Ok(HSTRING::from(take_pwstr(p)))
    }

    unsafe fn end_transfer(&self, ctx: &HSTRING) -> windows::core::Result<(u16, Vec<u32>)> {
        let v = self.command(&WPD_COMMAND_MTP_EXT_END_DATA_TRANSFER)?;
        v.SetStringValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_CONTEXT, PCWSTR(ctx.as_ptr()))?;
        let r = self.send(&v)?;
        Ok(Self::response(&r))
    }

    unsafe fn run(&self, op: u16, params: &[u32], data_out: Option<&[u8]>, data_in: bool) -> windows::core::Result<Response> {
        if let Some(out) = data_out {
            let v = self.op_command(&WPD_COMMAND_MTP_EXT_EXECUTE_COMMAND_WITH_DATA_TO_WRITE, op, params)?;
            v.SetUnsignedLargeIntegerValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_TOTAL_DATA_SIZE, out.len() as u64)?;
            let r = self.send(&v)?;
            let ctx = Self::context(&r)?;
            for chunk in out.chunks(READ_CHUNK as usize) {
                let w = self.command(&WPD_COMMAND_MTP_EXT_WRITE_DATA)?;
                w.SetStringValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_CONTEXT, PCWSTR(ctx.as_ptr()))?;
                w.SetUnsignedLargeIntegerValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_NUM_BYTES_TO_WRITE, chunk.len() as u64)?;
                w.SetBufferValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_DATA, chunk)?;
                if let Err(e) = self.send(&w) {
                    let _ = self.end_transfer(&ctx);
                    return Err(e);
                }
            }
            let (code, params) = self.end_transfer(&ctx)?;
            return Ok(Response { code, params, data: Vec::new() });
        }
        if data_in {
            let v = self.op_command(&WPD_COMMAND_MTP_EXT_EXECUTE_COMMAND_WITH_DATA_TO_READ, op, params)?;
            let r = self.send(&v)?;
            let ctx = Self::context(&r)?;
            let total = r.GetUnsignedLargeIntegerValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_TOTAL_DATA_SIZE).unwrap_or(0);
            let mut data = Vec::with_capacity(total.min(512 * 1024 * 1024) as usize);
            let mut zero_reads = 0;
            while (data.len() as u64) < total {
                let want = (total - data.len() as u64).min(READ_CHUNK as u64) as u32;
                let rd = self.command(&WPD_COMMAND_MTP_EXT_READ_DATA)?;
                rd.SetStringValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_CONTEXT, PCWSTR(ctx.as_ptr()))?;
                rd.SetUnsignedLargeIntegerValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_NUM_BYTES_TO_READ, want as u64)?;
                let buf = vec![0u8; want as usize];
                rd.SetBufferValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_DATA, &buf)?;
                let res = match self.send(&rd) {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = self.end_transfer(&ctx);
                        return Err(e);
                    }
                };
                let mut p: *mut u8 = std::ptr::null_mut();
                let mut n = 0u32;
                res.GetBufferValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_DATA, &mut p, &mut n)?;
                let read = res
                    .GetUnsignedLargeIntegerValue(&WPD_PROPERTY_MTP_EXT_TRANSFER_NUM_BYTES_READ)
                    .map(|x| x as u32)
                    .unwrap_or(n)
                    .min(n);
                if !p.is_null() {
                    data.extend_from_slice(std::slice::from_raw_parts(p, read as usize));
                    CoTaskMemFree(Some(p as *const _));
                }
                if read == 0 {
                    zero_reads += 1;
                    if zero_reads > 3 {
                        break;
                    }
                }
            }
            let (code, params) = self.end_transfer(&ctx)?;
            return Ok(Response { code, params, data });
        }
        let v = self.op_command(&WPD_COMMAND_MTP_EXT_EXECUTE_COMMAND_WITHOUT_DATA_PHASE, op, params)?;
        let r = self.send(&v)?;
        let (code, params) = Self::response(&r);
        Ok(Response { code, params, data: Vec::new() })
    }
}

impl Transport for WpdTransport {
    fn transact(&mut self, op: u16, params: &[u32], data_out: Option<&[u8]>, data_in: bool) -> Result<Response> {
        unsafe { self.run(op, params, data_out, data_in) }.map_err(werr)
    }

    fn poll_event(&mut self, timeout_ms: u64) -> Result<Option<crate::ptp::Event>> {
        std::thread::sleep(std::time::Duration::from_millis(timeout_ms.min(250)));
        Ok(None)
    }

    fn needs_session(&self) -> bool {
        false
    }

    fn kind(&self) -> &'static str {
        "USB (WPD)"
    }
}
