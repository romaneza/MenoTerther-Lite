//! PTP-over-USB framing (USB Still Image Capture Device class): every phase is a
//! "container" `[u32 length][u16 type][u16 code][u32 transaction id][payload]` sent over
//! the bulk pipes; events come from the interrupt pipe. The raw pipes are behind [`Pipe`]
//! so this can be tested without hardware.

use super::{Event, PtpError, Response, Result, Transport};

const TYPE_COMMAND: u16 = 1;
const TYPE_DATA: u16 = 2;
const TYPE_RESPONSE: u16 = 3;
const TYPE_EVENT: u16 = 4;

const HEADER: usize = 12;
/// Read buffer for bulk-in (multiple of every USB max packet size).
const READ_CHUNK: usize = 1024 * 1024;
/// Largest object we accept in one data phase (a CR3 is ~50 MB, 8K video frames are not photos).
const MAX_DATA: usize = 2 * 1024 * 1024 * 1024 - 1;

/// Raw USB endpoints of a PTP interface.
pub trait Pipe: Send {
    fn bulk_out(&mut self, data: &[u8], timeout_ms: u64) -> Result<usize>;
    /// Returns the number of bytes read (0 = zero length packet).
    fn bulk_in(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<usize>;
    /// Ok(None) when nothing arrived within the timeout.
    fn interrupt_in(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<Option<usize>>;
    fn max_packet_out(&self) -> usize;
}

pub struct UsbTransport<P: Pipe> {
    pipe: P,
    tid: u32,
    buf: Vec<u8>,
    /// Timeout for one bulk transfer.
    pub timeout_ms: u64,
}

impl<P: Pipe> UsbTransport<P> {
    pub fn new(pipe: P) -> Self {
        Self { pipe, tid: 0, buf: vec![0u8; READ_CHUNK], timeout_ms: 15_000 }
    }

    fn send_container(&mut self, ctype: u16, code: u16, tid: u32, payload: &[u8]) -> Result<()> {
        let total = HEADER + payload.len();
        if total > u32::MAX as usize {
            return Err(PtpError::Protocol("data terlalu besar".into()));
        }
        let mut first = Vec::with_capacity(HEADER + payload.len().min(READ_CHUNK));
        first.extend_from_slice(&(total as u32).to_le_bytes());
        first.extend_from_slice(&ctype.to_le_bytes());
        first.extend_from_slice(&code.to_le_bytes());
        first.extend_from_slice(&tid.to_le_bytes());
        let head_len = payload.len().min(READ_CHUNK - HEADER);
        first.extend_from_slice(&payload[..head_len]);
        self.write_all(&first)?;
        for chunk in payload[head_len..].chunks(READ_CHUNK) {
            self.write_all(chunk)?;
        }
        // A transfer that ends exactly on a packet boundary must be closed with a ZLP.
        let mp = self.pipe.max_packet_out().max(1);
        if total % mp == 0 {
            self.pipe.bulk_out(&[], self.timeout_ms)?;
        }
        Ok(())
    }

    fn write_all(&mut self, mut d: &[u8]) -> Result<()> {
        while !d.is_empty() {
            let n = self.pipe.bulk_out(d, self.timeout_ms)?;
            if n == 0 {
                return Err(PtpError::Io("bulk out menulis 0 byte".into()));
            }
            d = &d[n..];
        }
        Ok(())
    }

    /// Read one container: (type, code, tid, payload).
    fn read_container(&mut self) -> Result<(u16, u16, u32, Vec<u8>)> {
        // Skip zero length packets left over from a previous transfer.
        let mut n = 0;
        for _ in 0..4 {
            n = self.pipe.bulk_in(&mut self.buf, self.timeout_ms)?;
            if n > 0 {
                break;
            }
        }
        if n < HEADER {
            return Err(PtpError::Protocol(format!("container terlalu pendek ({n} byte)")));
        }
        let b = &self.buf;
        let len = u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize;
        let ctype = u16::from_le_bytes(b[4..6].try_into().unwrap());
        let code = u16::from_le_bytes(b[6..8].try_into().unwrap());
        let tid = u32::from_le_bytes(b[8..12].try_into().unwrap());
        if len < HEADER || len > MAX_DATA {
            return Err(PtpError::Protocol(format!("panjang container aneh: {len}")));
        }
        let mut payload = Vec::with_capacity(len - HEADER);
        payload.extend_from_slice(&b[HEADER..n.min(len)]);
        // Some cameras report len=0xFFFFFFFF... handled above; normal case: keep reading.
        while payload.len() < len - HEADER {
            let m = self.pipe.bulk_in(&mut self.buf, self.timeout_ms)?;
            if m == 0 {
                // Short transfer: camera ended the data phase early.
                break;
            }
            let want = len - HEADER - payload.len();
            payload.extend_from_slice(&self.buf[..m.min(want)]);
        }
        Ok((ctype, code, tid, payload))
    }

    fn parse_params(payload: &[u8]) -> Vec<u32> {
        payload.chunks_exact(4).take(5).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
    }
}

impl<P: Pipe> Transport for UsbTransport<P> {
    fn transact(&mut self, op: u16, params: &[u32], data_out: Option<&[u8]>, data_in: bool) -> Result<Response> {
        let tid = self.tid;
        self.tid = self.tid.wrapping_add(1);
        let mut p = Vec::with_capacity(params.len() * 4);
        for x in params {
            p.extend_from_slice(&x.to_le_bytes());
        }
        self.send_container(TYPE_COMMAND, op, tid, &p)?;
        if let Some(d) = data_out {
            self.send_container(TYPE_DATA, op, tid, d)?;
        }
        let mut data = Vec::new();
        loop {
            let (ctype, code, rtid, payload) = self.read_container()?;
            match ctype {
                TYPE_DATA => {
                    if !data_in {
                        // Unexpected but harmless: keep it.
                    }
                    data = payload;
                }
                TYPE_RESPONSE => {
                    if rtid != tid {
                        // Stale response from an earlier, timed-out transaction: skip it.
                        if rtid < tid {
                            continue;
                        }
                    }
                    return Ok(Response { code, params: Self::parse_params(&payload), data });
                }
                other => {
                    return Err(PtpError::Protocol(format!("tipe container tak terduga {other}")));
                }
            }
        }
    }

    fn poll_event(&mut self, timeout_ms: u64) -> Result<Option<Event>> {
        let mut buf = [0u8; 64];
        match self.pipe.interrupt_in(&mut buf, timeout_ms)? {
            Some(n) if n >= HEADER => {
                let ctype = u16::from_le_bytes(buf[4..6].try_into().unwrap());
                if ctype != TYPE_EVENT {
                    return Ok(None);
                }
                let code = u16::from_le_bytes(buf[6..8].try_into().unwrap());
                Ok(Some(Event { code, params: Self::parse_params(&buf[HEADER..n]) }))
            }
            _ => Ok(None),
        }
    }

    fn kind(&self) -> &'static str {
        "USB"
    }
}

// ---------------- Simulated camera (tests) ----------------

#[cfg(test)]
pub mod sim {
    //! A byte-level fake PTP camera behind the [`Pipe`] trait. It behaves like a Canon
    //! EOS body in remote/event mode: shots are queued with [`SimCamera::shoot`] and are
    //! reported through GetEvent (0x9116) as ObjectAddedEx records.
    use super::*;
    use crate::ptp::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    pub struct SimState {
        pub objects: Vec<(u32, String, Vec<u8>)>,
        pub pending_events: Vec<u8>,
        pub std_events: VecDeque<Event>,
        pub remote_mode: u32,
        pub event_mode: u32,
        pub capture_dest: u32,
        pub session_open: bool,
        pub canon: bool,
        pub ops_seen: Vec<u16>,
        pub unplugged: bool,
        pub transfer_complete: Vec<u32>,
        /// Sony PC Remote mode: shots wait in memory under handle 0xFFFFC001.
        pub sony: bool,
        pub sony_queue: VecDeque<(String, Vec<u8>)>,
        pub sony_handshake: Vec<u32>,
        pub sony_last: Option<(String, Vec<u8>)>,
        pub sony_repeat: u32,
    }

    #[derive(Clone)]
    pub struct SimCamera {
        pub st: Arc<Mutex<SimState>>,
        out_q: Arc<Mutex<VecDeque<Vec<u8>>>>,
        // partially received host->device bytes
        rx: Arc<Mutex<Vec<u8>>>,
        pending_cmd: Arc<Mutex<Option<(u16, u32, Vec<u32>)>>>,
        pub max_packet: usize,
    }

    impl SimCamera {
        pub fn new(canon: bool) -> Self {
            let st = SimState { canon, ..Default::default() };
            Self {
                st: Arc::new(Mutex::new(st)),
                out_q: Default::default(),
                rx: Default::default(),
                pending_cmd: Default::default(),
                max_packet: 512,
            }
        }

        pub fn new_sony() -> Self {
            let c = Self::new(false);
            c.st.lock().unwrap().sony = true;
            c
        }

        /// Simulate pressing the shutter: the camera writes `name` to the card.
        pub fn shoot(&self, name: &str, data: Vec<u8>) -> u32 {
            let mut st = self.st.lock().unwrap();
            if st.sony {
                if st.sony_handshake.len() >= 3 {
                    st.sony_queue.push_back((name.to_string(), data));
                    st.std_events.push_back(Event { code: EC_SONY_OBJECT_ADDED, params: vec![SONY_SHOT_HANDLE] });
                }
                return SONY_SHOT_HANDLE;
            }
            let handle = 0x9000_0000 + st.objects.len() as u32 + 1;
            if st.canon && st.event_mode == 1 {
                // ObjectAddedEx record (libgphoto2 layout)
                let mut rec = vec![0u8; 0x28];
                rec[4..8].copy_from_slice(&0xC181u32.to_le_bytes());
                rec[8..12].copy_from_slice(&handle.to_le_bytes());
                rec[12..16].copy_from_slice(&0x0001_0001u32.to_le_bytes());
                rec[16..18].copy_from_slice(&0xB108u16.to_le_bytes());
                rec[0x1c..0x20].copy_from_slice(&(data.len() as u32).to_le_bytes());
                rec[0x20..0x24].copy_from_slice(&0x9000_0000u32.to_le_bytes());
                rec.extend_from_slice(name.as_bytes());
                rec.push(0);
                let len = rec.len() as u32;
                rec[0..4].copy_from_slice(&len.to_le_bytes());
                st.pending_events.extend_from_slice(&rec);
            } else {
                st.std_events.push_back(Event { code: EC_OBJECT_ADDED, params: vec![handle] });
            }
            st.objects.push((handle, name.to_string(), data));
            handle
        }

        fn container(ctype: u16, code: u16, tid: u32, payload: &[u8]) -> Vec<u8> {
            let mut v = Vec::new();
            put_u32(&mut v, (HEADER + payload.len()) as u32);
            put_u16(&mut v, ctype);
            put_u16(&mut v, code);
            put_u32(&mut v, tid);
            v.extend_from_slice(payload);
            v
        }

        fn queue_out(&self, bytes: Vec<u8>) {
            // Split like real USB: transfers end with a short packet or a ZLP.
            let mut q = self.out_q.lock().unwrap();
            let mp = self.max_packet;
            let ends_on_boundary = bytes.len() % mp == 0;
            // deliver in arbitrary-size chunks of whole packets (simulate host buffer limits)
            for c in bytes.chunks(mp * 7) {
                q.push_back(c.to_vec());
            }
            if ends_on_boundary {
                q.push_back(Vec::new());
            }
        }

        fn respond(&self, op: u16, tid: u32, params: Vec<u32>, data_out: Option<Vec<u8>>) {
            let mut st = self.st.lock().unwrap();
            st.ops_seen.push(op);
            let ok = |me: &Self, p: &[u32]| {
                let mut pl = Vec::new();
                for x in p {
                    put_u32(&mut pl, *x);
                }
                me.queue_out(Self::container(TYPE_RESPONSE, RC_OK, tid, &pl));
            };
            let data = |me: &Self, d: &[u8]| {
                me.queue_out(Self::container(TYPE_DATA, op, tid, d));
                me.queue_out(Self::container(TYPE_RESPONSE, RC_OK, tid, &[]));
            };
            match op {
                OC_OPEN_SESSION => {
                    st.session_open = true;
                    drop(st);
                    ok(self, &[]);
                }
                OC_CLOSE_SESSION => {
                    st.session_open = false;
                    drop(st);
                    ok(self, &[]);
                }
                OC_GET_DEVICE_INFO => {
                    let mut d = Vec::new();
                    put_u16(&mut d, 100);
                    put_u32(&mut d, if st.canon { VENDOR_CANON } else if st.sony { VENDOR_SONY } else { 6 });
                    put_u16(&mut d, 100);
                    put_string(&mut d, "");
                    put_u16(&mut d, 0);
                    let ops: Vec<u16> = if st.sony {
                        vec![0x1001, 0x1002, 0x1003, 0x1008, 0x1009, 0x9201, 0x9202, 0x9209]
                    } else if st.canon {
                        vec![0x1001, 0x1002, 0x1003, 0x1007, 0x1008, 0x1009, 0x9110, 0x9114, 0x9115, 0x9116, 0x9117]
                    } else {
                        vec![0x1001, 0x1002, 0x1003, 0x1007, 0x1008, 0x1009]
                    };
                    put_u32(&mut d, ops.len() as u32);
                    for o in ops {
                        put_u16(&mut d, o);
                    }
                    for _ in 0..4 {
                        put_u32(&mut d, 0);
                    }
                    put_string(&mut d, if st.canon { "Canon Inc." } else if st.sony { "Sony Corporation" } else { "Generic Corp" });
                    put_string(&mut d, if st.canon { "Canon EOS R5" } else if st.sony { "ILCE-6000" } else { "Cam 1" });
                    put_string(&mut d, "1-1.0.0");
                    put_string(&mut d, "123456");
                    drop(st);
                    data(self, &d);
                }
                OC_CANON_EOS_SET_REMOTE_MODE => {
                    st.remote_mode = params.first().copied().unwrap_or(0);
                    drop(st);
                    ok(self, &[]);
                }
                OC_CANON_EOS_SET_EVENT_MODE => {
                    st.event_mode = params.first().copied().unwrap_or(0);
                    // Real bodies dump all properties on the first GetEvent.
                    let mut rec = Vec::new();
                    put_u32(&mut rec, 16);
                    put_u32(&mut rec, 0xC189); // PropValueChanged
                    put_u32(&mut rec, 0xD101);
                    put_u32(&mut rec, 3);
                    // capture destination: currently "computer", allowed [4, 1]
                    st.capture_dest = 4;
                    put_u32(&mut rec, 16);
                    put_u32(&mut rec, 0xC189);
                    put_u32(&mut rec, DPC_CANON_EOS_CAPTURE_DESTINATION);
                    put_u32(&mut rec, 4);
                    put_u32(&mut rec, 28);
                    put_u32(&mut rec, 0xC18A);
                    put_u32(&mut rec, DPC_CANON_EOS_CAPTURE_DESTINATION);
                    put_u32(&mut rec, 6);
                    put_u32(&mut rec, 2);
                    put_u32(&mut rec, 4);
                    put_u32(&mut rec, 1);
                    st.pending_events.extend_from_slice(&rec);
                    drop(st);
                    ok(self, &[]);
                }
                OC_CANON_EOS_SET_DEVICE_PROP_VALUE_EX => {
                    let d = data_out.unwrap_or_default();
                    if d.len() >= 12 {
                        let prop = u32::from_le_bytes(d[4..8].try_into().unwrap());
                        let val = u32::from_le_bytes(d[8..12].try_into().unwrap());
                        if prop == DPC_CANON_EOS_CAPTURE_DESTINATION {
                            st.capture_dest = val;
                        }
                    }
                    drop(st);
                    ok(self, &[]);
                }
                OC_CANON_EOS_GET_EVENT => {
                    let mut d = std::mem::take(&mut st.pending_events);
                    put_u32(&mut d, 8);
                    put_u32(&mut d, 0);
                    drop(st);
                    data(self, &d);
                }
                OC_CANON_EOS_TRANSFER_COMPLETE => {
                    st.transfer_complete.push(params.first().copied().unwrap_or(0));
                    drop(st);
                    ok(self, &[]);
                }
                OC_SONY_SDIO_CONNECT | OC_SONY_GET_EXT_DEVICE_INFO if st.sony => {
                    if op == OC_SONY_SDIO_CONNECT {
                        st.sony_handshake.push(params.first().copied().unwrap_or(0));
                    }
                    drop(st);
                    data(self, &[0u8; 8]);
                }
                OC_SONY_GET_ALL_EXT_DEVICE_PROP_INFO if st.sony => {
                    // header + a dummy u8 prop + ObjectInMemory (0xD215, u16)
                    let mut d = vec![2, 0, 0, 0, 0, 0, 0, 0];
                    d.extend_from_slice(&[0x07, 0x50, 0x02, 0x00, 1, 1, 5, 5, 0]);
                    let n = st.sony_queue.len() as u16;
                    d.extend_from_slice(&[0x15, 0xD2, 0x04, 0x00, 0, 1]);
                    put_u16(&mut d, 0);
                    put_u16(&mut d, if n > 0 { 0x8000 + n } else { 0 });
                    d.push(0);
                    drop(st);
                    data(self, &d);
                }
                _ if st.sony && (op == OC_GET_OBJECT_INFO || op == OC_GET_OBJECT) => {
                    // Like the a6000: with nothing pending it serves the last image again
                    // under a new name.
                    let mut front = st.sony_queue.front().cloned();
                    if op == OC_GET_OBJECT && front.is_some() {
                        st.sony_last = st.sony_queue.pop_front();
                    }
                    if front.is_none() {
                        if let Some((name, b)) = st.sony_last.clone() {
                            st.sony_repeat += 1;
                            front = Some((format!("{}{}", st.sony_repeat, name), b));
                        }
                    }
                    drop(st);
                    let Some((name, bytes)) = front else {
                        self.queue_out(Self::container(TYPE_RESPONSE, 0x2009, tid, &[]));
                        return;
                    };
                    if op == OC_GET_OBJECT {
                        data(self, &bytes);
                    } else {
                        let mut d = Vec::new();
                        put_u32(&mut d, 0x0001_0001);
                        put_u16(&mut d, 0x3801);
                        put_u16(&mut d, 0);
                        put_u32(&mut d, bytes.len() as u32);
                        d.extend_from_slice(&[0u8; 26]);
                        put_u32(&mut d, 0);
                        d.extend_from_slice(&[0u8; 10]);
                        put_string(&mut d, &name);
                        data(self, &d);
                    }
                }
                OC_GET_OBJECT_HANDLES if st.sony => {
                    drop(st);
                    self.queue_out(Self::container(TYPE_RESPONSE, 0x2005, tid, &[]));
                }
                OC_GET_OBJECT_HANDLES => {
                    let mut d = Vec::new();
                    put_u32(&mut d, st.objects.len() as u32);
                    for (h, _, _) in &st.objects {
                        put_u32(&mut d, *h);
                    }
                    drop(st);
                    data(self, &d);
                }
                OC_GET_OBJECT_INFO => {
                    let h = params.first().copied().unwrap_or(0);
                    let Some((_, name, bytes)) = st.objects.iter().find(|o| o.0 == h).cloned() else {
                        drop(st);
                        self.queue_out(Self::container(TYPE_RESPONSE, 0x2009, tid, &[]));
                        return;
                    };
                    let mut d = Vec::new();
                    put_u32(&mut d, 0x0001_0001);
                    put_u16(&mut d, 0x3801);
                    put_u16(&mut d, 0);
                    put_u32(&mut d, bytes.len() as u32);
                    d.extend_from_slice(&[0u8; 26]);
                    put_u32(&mut d, 0x9000_0000);
                    d.extend_from_slice(&[0u8; 10]);
                    put_string(&mut d, &name);
                    drop(st);
                    data(self, &d);
                }
                OC_GET_OBJECT => {
                    let h = params.first().copied().unwrap_or(0);
                    let obj = st.objects.iter().find(|o| o.0 == h).map(|o| o.2.clone());
                    drop(st);
                    match obj {
                        Some(b) => data(self, &b),
                        None => self.queue_out(Self::container(TYPE_RESPONSE, 0x2009, tid, &[])),
                    }
                }
                _ => {
                    drop(st);
                    self.queue_out(Self::container(TYPE_RESPONSE, 0x2005, tid, &[]));
                }
            }
        }
    }

    impl Pipe for SimCamera {
        fn bulk_out(&mut self, data: &[u8], _t: u64) -> Result<usize> {
            if self.st.lock().unwrap().unplugged {
                return Err(PtpError::Io("no device".into()));
            }
            let mut rx = self.rx.lock().unwrap();
            rx.extend_from_slice(data);
            // Process complete containers.
            loop {
                if rx.len() < HEADER {
                    break;
                }
                let len = u32::from_le_bytes(rx[0..4].try_into().unwrap()) as usize;
                if rx.len() < len {
                    break;
                }
                let c: Vec<u8> = rx.drain(..len).collect();
                let ctype = u16::from_le_bytes(c[4..6].try_into().unwrap());
                let code = u16::from_le_bytes(c[6..8].try_into().unwrap());
                let tid = u32::from_le_bytes(c[8..12].try_into().unwrap());
                let payload = c[HEADER..].to_vec();
                match ctype {
                    TYPE_COMMAND => {
                        let params = UsbTransport::<SimCamera>::parse_params(&payload);
                        if code == OC_CANON_EOS_SET_DEVICE_PROP_VALUE_EX {
                            *self.pending_cmd.lock().unwrap() = Some((code, tid, params));
                        } else {
                            self.respond(code, tid, params, None);
                        }
                    }
                    TYPE_DATA => {
                        if let Some((op, t, p)) = self.pending_cmd.lock().unwrap().take() {
                            self.respond(op, t, p, Some(payload));
                        }
                    }
                    _ => {}
                }
            }
            Ok(data.len())
        }

        fn bulk_in(&mut self, buf: &mut [u8], _t: u64) -> Result<usize> {
            if self.st.lock().unwrap().unplugged {
                return Err(PtpError::Io("no device".into()));
            }
            let mut q = self.out_q.lock().unwrap();
            let Some(mut chunk) = q.pop_front() else {
                return Err(PtpError::Io("timeout".into()));
            };
            if chunk.len() > buf.len() {
                let rest = chunk.split_off(buf.len());
                q.push_front(rest);
            }
            buf[..chunk.len()].copy_from_slice(&chunk);
            Ok(chunk.len())
        }

        fn interrupt_in(&mut self, buf: &mut [u8], _t: u64) -> Result<Option<usize>> {
            let mut st = self.st.lock().unwrap();
            if st.unplugged {
                return Err(PtpError::Io("no device".into()));
            }
            match st.std_events.pop_front() {
                Some(ev) => {
                    let mut pl = Vec::new();
                    for p in &ev.params {
                        put_u32(&mut pl, *p);
                    }
                    let c = Self::container(TYPE_EVENT, ev.code, 0, &pl);
                    buf[..c.len()].copy_from_slice(&c);
                    Ok(Some(c.len()))
                }
                None => Ok(None),
            }
        }

        fn max_packet_out(&self) -> usize {
            self.max_packet
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::SimCamera;
    use super::*;
    use crate::ptp::*;

    #[test]
    fn session_and_device_info() {
        let cam = SimCamera::new(true);
        let mut c = Camera::new(Box::new(UsbTransport::new(cam.clone())));
        c.open_session().unwrap();
        let di = c.device_info().unwrap();
        assert!(di.is_canon_eos());
        assert_eq!(di.display_name(), "Canon EOS R5");
        assert!(cam.st.lock().unwrap().session_open);
    }

    #[test]
    fn large_object_and_packet_boundaries() {
        let cam = SimCamera::new(false);
        let mut c = Camera::new(Box::new(UsbTransport::new(cam.clone())));
        c.open_session().unwrap();
        // sizes around packet and chunk boundaries
        for size in [0usize, 1, 500, 512 - 12, 512, 1024 * 1024 - 12, 1024 * 1024, 3 * 1024 * 1024 + 7] {
            let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            let h = cam.shoot(&format!("F{size}.JPG"), data.clone());
            let got = c.get_object(h).unwrap();
            assert_eq!(got.len(), data.len(), "size {size}");
            assert!(got == data, "content mismatch for size {size}");
            let info = c.object_info(h).unwrap();
            assert_eq!(info.filename, format!("F{size}.JPG"));
            assert_eq!(info.size as usize, size);
        }
    }

    #[test]
    fn data_out_reaches_camera() {
        let cam = SimCamera::new(true);
        let mut c = Camera::new(Box::new(UsbTransport::new(cam.clone())));
        c.open_session().unwrap();
        let mut d = Vec::new();
        put_u32(&mut d, 12);
        put_u32(&mut d, DPC_CANON_EOS_CAPTURE_DESTINATION);
        put_u32(&mut d, 4);
        c.op_out(OC_CANON_EOS_SET_DEVICE_PROP_VALUE_EX, &[], &d).unwrap();
        assert_eq!(cam.st.lock().unwrap().capture_dest, 4);
    }
}
