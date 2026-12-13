pub mod library;
pub mod media;
pub mod ptp;
pub mod tether;

#[cfg(not(windows))]
pub mod backend_usb;
#[cfg(windows)]
pub mod backend_wpd;

use library::{Library, Photo, Sink};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Base folder where photos are saved.
    pub save_dir: String,
    /// Put each day's photos in a YYYY-MM-DD subfolder.
    pub date_subfolder: bool,
    /// "jpeg" = copy JPEG/HEIF only (faster), anything else = JPEG + RAW.
    pub file_mode: String,
}

impl Default for Settings {
    fn default() -> Self {
        let base = dirs::picture_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir)
            .join("MenoTether");
        Self { save_dir: base.to_string_lossy().to_string(), date_subfolder: true, file_mode: "all".into() }
    }
}

impl Settings {
    pub fn sanitized(mut self) -> Self {
        let dir = self.save_dir.trim().to_string();
        if dir.is_empty() || !std::path::Path::new(&dir).is_absolute() {
            self.save_dir = Settings::default().save_dir;
        } else {
            self.save_dir = dir;
        }
        self
    }
}

/// The platform's way of reaching a camera over USB.
pub fn platform_backend() -> Box<dyn tether::Backend> {
    #[cfg(windows)]
    {
        Box::new(backend_wpd::WpdBackend::new())
    }
    #[cfg(not(windows))]
    {
        Box::new(backend_usb::UsbBackend::new())
    }
}

struct TauriSink(AppHandle);

impl Sink for TauriSink {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.0.emit(event, payload);
    }
}

#[derive(Default)]
struct Inner {
    settings: Settings,
    tether: Option<tether::Tether>,
    library: Option<Arc<Library>>,
}

struct AppState(Mutex<Inner>);

#[derive(Serialize)]
struct Status {
    running: bool,
    camera: Option<String>,
    root: Option<String>,
}

fn settings_path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("settings.json"))
}

fn load_settings(app: &AppHandle) -> Settings {
    settings_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
        .unwrap_or_default()
        .sanitized()
}

fn status_of(inner: &Inner) -> Status {
    Status {
        running: inner.tether.is_some(),
        camera: inner.tether.as_ref().and_then(|t| t.camera.lock().unwrap().clone()),
        root: inner.library.as_ref().map(|l| l.root.to_string_lossy().to_string()),
    }
}

#[tauri::command]
async fn get_settings(state: State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.0.lock().await.settings.clone())
}

#[tauri::command]
async fn save_settings(app: AppHandle, state: State<'_, AppState>, settings: Settings) -> Result<(), String> {
    let settings = settings.sanitized();
    if let Some(p) = settings_path(&app) {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        std::fs::write(&p, serde_json::to_string_pretty(&settings).unwrap()).map_err(|e| e.to_string())?;
    }
    let mut inner = state.0.lock().await;
    if let Some(t) = &inner.tether {
        t.jpeg_only.store(settings.file_mode == "jpeg", std::sync::atomic::Ordering::SeqCst);
    }
    inner.settings = settings;
    Ok(())
}

#[tauri::command]
async fn status(state: State<'_, AppState>) -> Result<Status, String> {
    Ok(status_of(&*state.0.lock().await))
}

async fn stop_tether(inner: &mut Inner) {
    if let Some(t) = inner.tether.take() {
        // Joining waits for the worker to release the USB device.
        let _ = tokio::task::spawn_blocking(move || t.stop()).await;
    }
}

#[tauri::command]
async fn start_tether(app: AppHandle, state: State<'_, AppState>) -> Result<Status, String> {
    let mut inner = state.0.lock().await;
    stop_tether(&mut inner).await;
    let settings = inner.settings.clone();
    let mut root = PathBuf::from(&settings.save_dir);
    if settings.date_subfolder {
        root.push(chrono::Local::now().format("%Y-%m-%d").to_string());
    }
    std::fs::create_dir_all(&root).map_err(|e| {
        format!(
            "Tidak bisa membuat folder {}: {e}. Pilih folder simpan lain di Pengaturan (misalnya di Pictures).",
            root.display()
        )
    })?;
    let sink: Arc<dyn Sink> = Arc::new(TauriSink(app.clone()));
    let lib = match &inner.library {
        Some(l) if l.root == root => l.clone(),
        _ => {
            let l = Library::new(root.clone(), sink.clone()).map_err(|e| e.to_string())?;
            let l2 = l.clone();
            tokio::spawn(async move { l2.scan_existing(300).await });
            l
        }
    };
    let t = tether::Tether::start(platform_backend(), lib.clone(), sink.clone(), tokio::runtime::Handle::current());
    t.jpeg_only.store(settings.file_mode == "jpeg", std::sync::atomic::Ordering::SeqCst);
    sink.log("ok", format!("MenoTether lite v{}: menunggu kamera di kabel USB. Folder: {}", env!("CARGO_PKG_VERSION"), root.display()));
    inner.tether = Some(t);
    inner.library = Some(lib);
    Ok(status_of(&inner))
}

#[tauri::command]
async fn stop(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let mut inner = state.0.lock().await;
    if inner.tether.is_some() {
        stop_tether(&mut inner).await;
        let _ = app.emit("camera", serde_json::json!({ "connected": false }));
        TauriSink(app).log("info", "Tether dihentikan, kamera dilepas".into());
    }
    Ok(())
}

#[tauri::command]
async fn list_photos(state: State<'_, AppState>) -> Result<Vec<Photo>, String> {
    Ok(state.0.lock().await.library.as_ref().map(|l| l.photos()).unwrap_or_default())
}

#[tauri::command]
async fn open_folder(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let inner = state.0.lock().await;
    let dir = inner
        .library
        .as_ref()
        .map(|l| l.root.clone())
        .unwrap_or_else(|| PathBuf::from(&inner.settings.save_dir));
    let _ = std::fs::create_dir_all(&dir);
    app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
async fn reveal_file(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let settings = load_settings(app.handle());
            app.manage(AppState(Mutex::new(Inner { settings, ..Default::default() })));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            status,
            start_tether,
            stop,
            list_photos,
            open_folder,
            reveal_file
        ])
        .run(tauri::generate_context!())
        .expect("error while running MenoTether lite");
}
