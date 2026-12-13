//! The photo library for one tether session: receives "file finished" notifications,
//! waits until the file is really complete, builds previews/thumbnails and EXIF,
//! pairs RAW+JPEG shots and tells the UI.

use crate::media::{self, ExifInfo, Kind};
use serde::Serialize;
use serde_json::json;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const CACHE_DIR: &str = ".menopreview-cache";

/// Where events go (Tauri in the app, a collector in tests).
pub trait Sink: Send + Sync {
    fn emit(&self, event: &str, payload: serde_json::Value);
    fn log(&self, level: &str, msg: String) {
        self.emit("log", json!({ "level": level, "msg": msg, "time": now_ms() }));
    }
}

impl std::fmt::Debug for dyn Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sink")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Photo {
    pub id: u64,
    pub name: String,
    /// Folder relative to the session root ("" for root).
    pub folder: String,
    pub kind: Kind,
    pub jpeg_path: Option<String>,
    pub raw_path: Option<String>,
    pub other_path: Option<String>,
    /// Displayable JPEG (original JPEG, or the preview extracted from the RAW).
    pub preview: Option<String>,
    /// True when `preview` already has orientation applied (RAW previews).
    pub preview_oriented: bool,
    pub thumb: Option<String>,
    pub size: u64,
    pub received: i64,
    pub exif: ExifInfo,
    pub version: u32,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Debug)]
pub struct Library {
    pub root: PathBuf,
    cache: PathBuf,
    photos: Mutex<Vec<Photo>>,
    next_id: AtomicU64,
    inflight: Mutex<HashSet<PathBuf>>,
    /// Serializes processing so RAW+JPEG partners pair up and order is preserved.
    process_lock: Mutex<()>,
    sink: Arc<dyn Sink>,
}

impl Library {
    pub fn new(root: PathBuf, sink: Arc<dyn Sink>) -> std::io::Result<Arc<Self>> {
        let cache = root.join(CACHE_DIR);
        std::fs::create_dir_all(cache.join("thumbs"))?;
        std::fs::create_dir_all(cache.join("previews"))?;
        Ok(Arc::new(Self {
            root,
            cache,
            photos: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            inflight: Mutex::new(HashSet::new()),
            process_lock: Mutex::new(()),
            sink,
        }))
    }

    pub fn photos(&self) -> Vec<Photo> {
        self.photos.lock().unwrap().clone()
    }

    /// Map an FTP-namespace path to a local path under the root. Rejects `..`.
    pub fn local_path(&self, ftp_path: &str) -> Option<PathBuf> {
        let mut p = self.root.clone();
        for comp in ftp_path.split(['/', '\\']) {
            match comp {
                "" | "." => {}
                ".." => return None,
                c => p.push(c),
            }
        }
        Some(p)
    }

    /// Called when the FTP server finished a STOR/APPE (or rename). `expected` is the byte
    /// count the server reported.
    pub async fn on_file(self: &Arc<Self>, path: PathBuf, expected: Option<u64>) {
        if path.starts_with(&self.cache) {
            return;
        }
        let kind = media::classify(&path);
        let name = file_name(&path);
        if kind == Kind::Other {
            self.sink.log("info", format!("File diterima (bukan foto): {name}"));
            return;
        }
        {
            let mut inflight = self.inflight.lock().unwrap();
            if !inflight.insert(path.clone()) {
                return;
            }
        }
        let ok = wait_until_complete(&path, kind, expected).await;
        if !ok {
            self.sink.log("warn", format!("File tidak lengkap: {name}"));
            self.inflight.lock().unwrap().remove(&path);
            return;
        }
        let me = self.clone();
        let p2 = path.clone();
        let res = tokio::task::spawn_blocking(move || me.process(&p2, kind)).await;
        self.inflight.lock().unwrap().remove(&path);
        match res {
            Ok(Err(e)) => self.sink.log("error", format!("Gagal memproses {name}: {e}")),
            Err(e) => self.sink.log("error", format!("Gagal memproses {name}: {e}")),
            _ => {}
        }
    }

    /// Load photos already in the folder (newest `limit`), e.g. after restarting the app.
    pub async fn scan_existing(self: &Arc<Self>, limit: usize) {
        let root = self.root.clone();
        let cache = self.cache.clone();
        let files = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            walk(&root, &cache, &mut out, 0);
            out.sort_by_key(|(_, t)| *t);
            let skip = out.len().saturating_sub(limit);
            out.into_iter().skip(skip).map(|(p, _)| p).collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for p in files {
            let kind = media::classify(&p);
            let me = self.clone();
            let _ = tokio::task::spawn_blocking(move || me.process(&p, kind)).await;
        }
    }

    fn process(&self, path: &Path, kind: Kind) -> Result<(), String> {
        let _guard = self.process_lock.lock().unwrap_or_else(|e| e.into_inner());
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let size = data.len() as u64;
        let preview_bytes: Option<&[u8]> = match kind {
            Kind::Jpeg => Some(&data),
            Kind::Raw | Kind::Heif => media::extract_largest_jpeg(&data),
            Kind::Other => None,
        };
        let exif = media::read_exif(path, Some(&data), if kind == Kind::Jpeg { None } else { preview_bytes });
        let orientation = exif.orientation.unwrap_or(1);
        let path_str = path.to_string_lossy().to_string();
        let folder = path
            .parent()
            .and_then(|p| p.strip_prefix(&self.root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let stem_key = stem_key(path);

        // Find an existing entry (same file re-sent, or the RAW/JPEG partner).
        let existing = {
            let photos = self.photos.lock().unwrap();
            photos
                .iter()
                .find(|p| p.folder == folder && stem_key_of_name(&p.name) == stem_key)
                .map(|p| (p.id, p.clone()))
        };
        let (id, mut photo, is_new) = match existing {
            Some((id, p)) => (id, p, false),
            None => {
                let id = self.next_id.fetch_add(1, Ordering::SeqCst);
                (
                    id,
                    Photo {
                        id,
                        name: file_name(path),
                        folder: folder.clone(),
                        kind,
                        jpeg_path: None,
                        raw_path: None,
                        other_path: None,
                        preview: None,
                        preview_oriented: false,
                        thumb: None,
                        size,
                        received: now_ms(),
                        exif: ExifInfo::default(),
                        version: 0,
                    },
                    true,
                )
            }
        };

        // A JPEG partner always wins as the display image.
        let jpeg_wins = kind == Kind::Jpeg || photo.jpeg_path.is_none();
        match kind {
            Kind::Jpeg => photo.jpeg_path = Some(path_str.clone()),
            Kind::Raw => photo.raw_path = Some(path_str.clone()),
            _ => photo.other_path = Some(path_str.clone()),
        }
        if jpeg_wins {
            photo.name = file_name(path);
            photo.kind = kind;
            photo.size = size;
            photo.exif = exif;
            if let Some(pb) = preview_bytes {
                let thumb = self.cache.join("thumbs").join(format!("{id}.jpg"));
                if let Err(e) = media::make_thumbnail(pb, orientation, &thumb, 400) {
                    self.sink.log("warn", format!("Thumbnail gagal untuk {}: {e}", photo.name));
                } else {
                    photo.thumb = Some(thumb.to_string_lossy().to_string());
                }
                if kind == Kind::Jpeg {
                    photo.preview = Some(path_str.clone());
                    photo.preview_oriented = false;
                } else {
                    let prev = self.cache.join("previews").join(format!("{id}.jpg"));
                    media::write_oriented_jpeg(pb, orientation, &prev)?;
                    photo.preview = Some(prev.to_string_lossy().to_string());
                    photo.preview_oriented = true;
                }
            }
        } else if photo.exif.is_empty() {
            photo.exif = exif;
        }
        photo.received = now_ms();
        photo.version += 1;

        {
            let mut photos = self.photos.lock().unwrap();
            if let Some(slot) = photos.iter_mut().find(|p| p.id == id) {
                *slot = photo.clone();
            } else {
                photos.push(photo.clone());
            }
        }
        let event = if is_new { "photo-added" } else { "photo-updated" };
        self.sink.emit(event, serde_json::to_value(&photo).unwrap_or_default());
        Ok(())
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

fn stem_key(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn stem_key_of_name(name: &str) -> String {
    stem_key(Path::new(name))
}

fn walk(dir: &Path, skip: &Path, out: &mut Vec<(PathBuf, std::time::SystemTime)>, depth: u32) {
    if depth > 6 || dir.starts_with(skip) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            walk(&p, skip, out, depth + 1);
        } else if media::classify(&p) != Kind::Other {
            out.push((p, md.modified().unwrap_or(std::time::UNIX_EPOCH)));
        }
    }
}

/// Wait until the file on disk is complete: size matches what the server reported, stops
/// changing, and (for JPEG) ends with the EOI marker. Gives up after ~15 s.
async fn wait_until_complete(path: &Path, kind: Kind, expected: Option<u64>) -> bool {
    let mut last: Option<u64> = None;
    let mut stable = 0;
    for _ in 0..60 {
        let size = tokio::fs::metadata(path).await.map(|m| m.len()).ok();
        if let Some(sz) = size {
            let big_enough = expected.map_or(true, |e| sz >= e) && sz > 0;
            if Some(sz) == last && big_enough {
                stable += 1;
            } else {
                stable = 0;
            }
            last = Some(sz);
            let need = if expected.is_some() { 1 } else { 2 };
            if stable >= need {
                if kind != Kind::Jpeg || media::jpeg_looks_complete(path) {
                    return true;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    false
}
