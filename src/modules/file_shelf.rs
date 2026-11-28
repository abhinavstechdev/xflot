use crate::activity::types::{FileTrayView, ShelfItem, ShelfSourceKind};
use crate::core::config::FileShelfConfig;
use crate::core::events::{AppEvent, EventBus};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use windows::core::{implement, w, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    E_NOTIMPL, E_UNEXPECTED, FALSE, HWND, POINT, POINTL, S_FALSE, S_OK, SIZE, TRUE,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, IStream, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, ReleaseStgMedium, CF_DIB, CF_HDROP, CF_UNICODETEXT,
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{
    DragQueryFileW, ILCreateFromPathW, ILFree, IShellItem, IShellItemImageFactory,
    SHCreateItemFromParsingName, SHCreateMemStream, SHOpenFolderAndSelectItems, DROPFILES, HDROP,
    SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};

const MAX_THUMB_CACHE: usize = 24;
const MAX_IMAGE_PREVIEW_BYTES: u64 = 25 * 1024 * 1024;
const THUMB_DIM: u32 = 44;

#[derive(Debug, Clone, Default)]
pub struct StageSummary {
    pub added: usize,
    pub bumped: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedShelfItem {
    path: String,
    pinned: bool,
    source_kind: ShelfSourceKind,
    added_order: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedShelf {
    items: Vec<PersistedShelfItem>,
}

#[derive(Default)]
struct ThumbQueueInner {
    pending: VecDeque<(u64, String, u64)>, // (item_id, path, hash)
    closed: bool,
}

struct ThumbCacheEntry {
    bgra: Option<Vec<u8>>,
    size: (u32, u32),
    last_used: u64,
}

pub struct FileShelfEngine {
    next_id: u64,
    next_order: u64,
    use_tick: u64,
    thumb_cache: HashMap<u64, ThumbCacheEntry>,
    queued_hashes: HashSet<u64>,
    thumb_q: Arc<(Mutex<ThumbQueueInner>, Condvar)>,
    worker_started: bool,
    bus: EventBus,
}

impl Drop for FileShelfEngine {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.thumb_q;
        if let Ok(mut g) = lock.lock() {
            g.closed = true;
            cvar.notify_all();
        }
    }
}

impl FileShelfEngine {
    pub fn new(bus: EventBus) -> Self {
        Self {
            next_id: 1,
            next_order: 1,
            use_tick: 1,
            thumb_cache: HashMap::with_capacity(MAX_THUMB_CACHE),
            queued_hashes: HashSet::new(),
            thumb_q: Arc::new((Mutex::new(ThumbQueueInner::default()), Condvar::new())),
            worker_started: false,
            bus,
        }
    }

    pub fn shelf_data_path() -> PathBuf {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        appdata.join("xflot").join("shelf.toml")
    }

    pub fn temp_dir_path() -> PathBuf {
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        appdata.join("xflot").join("shelf_temp")
    }

    pub fn load_persisted(&mut self, cfg: &FileShelfConfig, view: &mut FileTrayView) {
        self.load_persisted_from(&Self::shelf_data_path(), cfg, view);
    }

    pub fn load_persisted_from(&mut self, path: &Path, cfg: &FileShelfConfig, view: &mut FileTrayView) {
        view.view_mode = cfg.view_mode;
        if !cfg.persist_items {
            return;
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return;
        };
        let Ok(persisted) = toml::from_str::<PersistedShelf>(&raw) else {
            return;
        };
        for p_item in persisted.items.into_iter().take(cfg.max_items.max(1)) {
            if !Path::new(&p_item.path).exists() {
                continue;
            }
            if let Some(mut item) = build_shelf_item(
                self.alloc_id(),
                p_item.path,
                p_item.source_kind,
                self.alloc_order(),
            ) {
                item.pinned = p_item.pinned;
                view.items.push(item);
            }
        }
        sort_shelf_items(&mut view.items);
        self.request_visible_thumbs(view);
    }

    pub fn save_persisted(&self, cfg: &FileShelfConfig, view: &FileTrayView) {
        self.save_persisted_to(&Self::shelf_data_path(), cfg, view);
    }

    pub fn save_persisted_to(&self, path: &Path, cfg: &FileShelfConfig, view: &FileTrayView) {
        if !cfg.persist_items {
            let _ = fs::remove_file(path);
            return;
        }
        let payload = PersistedShelf {
            items: view
                .items
                .iter()
                .map(|it| PersistedShelfItem {
                    path: it.path.clone(),
                    pinned: it.pinned,
                    source_kind: it.source_kind,
                    added_order: it.added_order,
                })
                .collect(),
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(text) = toml::to_string_pretty(&payload) {
            let tmp = path.with_extension("toml.tmp");
            if fs::write(&tmp, text).is_ok() {
                let _ = fs::rename(&tmp, path);
            }
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    fn alloc_order(&mut self) -> u64 {
        let ord = self.next_order;
        self.next_order = self.next_order.wrapping_add(1).max(1);
        ord
    }

    pub fn stage_paths(
        &mut self,
        paths: &[String],
        source_kind: ShelfSourceKind,
        cfg: &FileShelfConfig,
        view: &mut FileTrayView,
    ) -> StageSummary {
        let mut summary = StageSummary::default();
        let max_items = cfg.max_items.clamp(4, 128);

        for raw in paths {
            let cleaned = normalize_input_path(raw);
            if cleaned.is_empty() || !Path::new(&cleaned).exists() {
                summary.skipped += 1;
                continue;
            }
            let key_low = cleaned.to_ascii_lowercase();
            if let Some(existing) = view
                .items
                .iter_mut()
                .find(|it| it.path.to_ascii_lowercase() == key_low)
            {
                existing.added_order = self.alloc_order();
                existing.available = true;
                if let Ok(meta) = fs::metadata(&existing.path) {
                    existing.is_dir = meta.is_dir();
                    existing.size_bytes = if existing.is_dir { 0 } else { meta.len() };
                    existing.size_label = format_size(existing.size_bytes, existing.is_dir);
                }
                summary.bumped += 1;
                continue;
            }

            let id = self.alloc_id();
            let ord = self.alloc_order();
            if let Some(mut item) = build_shelf_item(id, cleaned, source_kind, ord) {
                if let Some(cached) = self.thumb_cache.get_mut(&item.thumb_hash) {
                    self.use_tick += 1;
                    cached.last_used = self.use_tick;
                    item.thumb_bgra = cached.bgra.clone();
                    item.thumb_size = cached.size;
                }
                view.items.push(item);
                summary.added += 1;
            } else {
                summary.skipped += 1;
            }
        }

        // Enforce max item limit by evicting oldest unpinned entries first
        while view.items.len() > max_items {
            if let Some((evict_idx, _)) = view
                .items
                .iter()
                .enumerate()
                .filter(|(_, it)| !it.pinned)
                .min_by_key(|(_, it)| it.added_order)
            {
                let removed = view.items.remove(evict_idx);
                cleanup_temp_item(&removed);
            } else {
                break;
            }
        }

        sort_shelf_items(&mut view.items);
        view.scroll_offset = view.clamped_offset();

        if summary.added > 0 || summary.bumped > 0 {
            let msg = if summary.added > 0 && summary.bumped > 0 {
                format!("Staged {} new · {} updated", summary.added, summary.bumped)
            } else if summary.added > 0 {
                format!(
                    "Staged {} item{}",
                    summary.added,
                    if summary.added == 1 { "" } else { "s" }
                )
            } else {
                "Moved to top of shelf".to_string()
            };
            view.status_banner = Some(msg);
            view.status_until = Some(Instant::now() + std::time::Duration::from_millis(1800));
            self.save_persisted(cfg, view);
            self.request_visible_thumbs(view);
        }

        summary
    }

    pub fn stage_from_clipboard(
        &mut self,
        hwnd: HWND,
        cfg: &FileShelfConfig,
        view: &mut FileTrayView,
    ) -> StageSummary {
        let mut staged_paths: Vec<String> = Vec::new();
        let mut is_temp_img = false;

        unsafe {
            if OpenClipboard(hwnd).is_err() {
                return StageSummary::default();
            }
            let _guard = ClipboardCloseGuard;

            if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
                    let hdrop = HDROP(handle.0 as *mut _);
                    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                    let mut buf = [0u16; 520];
                    for i in 0..count {
                        let len = DragQueryFileW(hdrop, i, Some(&mut buf));
                        if len > 0 {
                            staged_paths.push(String::from_utf16_lossy(&buf[..len as usize]));
                        }
                    }
                }
            } else {
                let png_fmt = RegisterClipboardFormatW(w!("PNG"));
                if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok() {
                    if let Ok(handle) = GetClipboardData(png_fmt) {
                        if let Some(bytes) = copy_hglobal_bytes(windows::Win32::Foundation::HGLOBAL(handle.0 as *mut _), 20 * 1024 * 1024) {
                            if let Some(tmp_path) = write_temp_clipboard_png(&bytes) {
                                staged_paths.push(tmp_path);
                                is_temp_img = true;
                            }
                        }
                    }
                } else if IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() {
                    if let Ok(handle) = GetClipboardData(CF_DIB.0 as u32) {
                        if let Some(dib) = copy_hglobal_bytes(windows::Win32::Foundation::HGLOBAL(handle.0 as *mut _), 20 * 1024 * 1024) {
                            if let Some(tmp_path) = encode_dib_to_temp_png(&dib) {
                                staged_paths.push(tmp_path);
                                is_temp_img = true;
                            }
                        }
                    }
                }
            }
        }

        if staged_paths.is_empty() {
            view.status_banner = Some("No files or image in clipboard".to_string());
            view.status_until = Some(Instant::now() + std::time::Duration::from_millis(1600));
            return StageSummary::default();
        }

        let kind = if is_temp_img {
            ShelfSourceKind::ClipboardTemp
        } else {
            ShelfSourceKind::OriginalRef
        };
        self.stage_paths(&staged_paths, kind, cfg, view)
    }

    pub fn remove_item(&mut self, id: u64, cfg: &FileShelfConfig, view: &mut FileTrayView) -> bool {
        if let Some(pos) = view.items.iter().position(|it| it.id == id) {
            let removed = view.items.remove(pos);
            cleanup_temp_item(&removed);
            if view.selected_id == Some(id) {
                view.selected_id = None;
            }
            view.scroll_offset = view.clamped_offset();
            self.save_persisted(cfg, view);
            self.request_visible_thumbs(view);
            true
        } else {
            false
        }
    }

    pub fn clear_shelf(&mut self, cfg: &FileShelfConfig, view: &mut FileTrayView) {
        let has_unpinned = view.items.iter().any(|it| !it.pinned);
        let mut kept = Vec::new();
        for item in view.items.drain(..) {
            if has_unpinned && item.pinned {
                kept.push(item);
            } else {
                cleanup_temp_item(&item);
            }
        }
        view.items = kept;
        view.selected_id = None;
        view.scroll_offset = 0;
        if view.items.is_empty() {
            self.thumb_cache.clear();
        }
        self.save_persisted(cfg, view);
    }

    pub fn toggle_pin(&mut self, id: u64, cfg: &FileShelfConfig, view: &mut FileTrayView) {
        if let Some(it) = view.items.iter_mut().find(|i| i.id == id) {
            it.pinned = !it.pinned;
            sort_shelf_items(&mut view.items);
            self.save_persisted(cfg, view);
        }
    }

    pub fn validate_all_available(&mut self, cfg: &FileShelfConfig, view: &mut FileTrayView) {
        let mut changed = false;
        for it in &mut view.items {
            let exists = Path::new(&it.path).exists();
            if it.available != exists {
                it.available = exists;
                changed = true;
            }
        }
        if changed {
            self.save_persisted(cfg, view);
        }
    }

    pub fn validate_item_available(&mut self, id: u64, view: &mut FileTrayView) -> Option<String> {
        let item = view.items.iter_mut().find(|i| i.id == id)?;
        let exists = Path::new(&item.path).exists();
        item.available = exists;
        if exists {
            Some(item.path.clone())
        } else {
            view.status_banner = Some("Source item no longer exists".to_string());
            view.status_until = Some(Instant::now() + std::time::Duration::from_millis(1800));
            None
        }
    }

    pub fn copy_path_to_clipboard(&self, hwnd: HWND, path: &str, view: &mut FileTrayView) -> bool {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes_len = wide.len() * 2;
        unsafe {
            let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes_len) else {
                return false;
            };
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);

            if OpenClipboard(hwnd).is_ok() {
                let _ = EmptyClipboard();
                let res = SetClipboardData(
                    CF_UNICODETEXT.0 as u32,
                    windows::Win32::Foundation::HANDLE(hmem.0 as *mut _),
                );
                let _ = CloseClipboard();
                if res.is_ok() {
                    view.status_banner = Some("Copied path to clipboard".to_string());
                    view.status_until = Some(Instant::now() + std::time::Duration::from_millis(1500));
                    return true;
                }
            }
        }
        false
    }

    pub fn reveal_in_explorer(&self, path: &str) {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
            if !pidl.is_null() {
                let _ = SHOpenFolderAndSelectItems(pidl, None, 0);
                ILFree(Some(pidl));
            }
        }
    }

    pub fn request_visible_thumbs(&mut self, view: &FileTrayView) {
        let off = view.clamped_offset();
        let cap = view.visible_capacity();
        let mut to_queue = Vec::new();
        for it in view.items.iter().skip(off).take(cap) {
            if it.thumb_bgra.is_some() || !it.available {
                continue;
            }
            if let Some(cached) = self.thumb_cache.get_mut(&it.thumb_hash) {
                self.use_tick += 1;
                cached.last_used = self.use_tick;
                continue;
            }
            if !self.queued_hashes.contains(&it.thumb_hash) {
                self.queued_hashes.insert(it.thumb_hash);
                to_queue.push((it.id, it.path.clone(), it.thumb_hash));
            }
        }

        if to_queue.is_empty() {
            return;
        }
        self.ensure_thumb_worker();
        let (lock, cvar) = &*self.thumb_q;
        if let Ok(mut g) = lock.lock() {
            for entry in to_queue {
                g.pending.push_back(entry);
            }
            cvar.notify_one();
        }
    }

    pub fn apply_thumb_ready(
        &mut self,
        item_id: u64,
        hash: u64,
        bgra: Option<Vec<u8>>,
        size: (u32, u32),
        view: &mut FileTrayView,
    ) {
        self.queued_hashes.remove(&hash);
        self.use_tick += 1;
        if self.thumb_cache.len() >= MAX_THUMB_CACHE {
            if let Some((&evict_k, _)) = self.thumb_cache.iter().min_by_key(|(_, v)| v.last_used) {
                self.thumb_cache.remove(&evict_k);
            }
        }
        self.thumb_cache.insert(
            hash,
            ThumbCacheEntry {
                bgra: bgra.clone(),
                size,
                last_used: self.use_tick,
            },
        );
        for it in &mut view.items {
            if it.id == item_id || it.thumb_hash == hash {
                it.thumb_bgra = bgra.clone();
                it.thumb_size = size;
            }
        }
    }

    fn ensure_thumb_worker(&mut self) {
        if self.worker_started {
            return;
        }
        self.worker_started = true;
        let q = self.thumb_q.clone();
        let bus = self.bus.clone();
        std::thread::Builder::new()
            .name("xflot-shelf-thumb".into())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let mut wic: Option<IWICImagingFactory> = None;
                let (lock, cvar) = &*q;
                loop {
                    let task = {
                        let Ok(mut g) = lock.lock() else { break; };
                        while !g.closed && g.pending.is_empty() {
                            match cvar.wait(g) {
                                Ok(guard) => g = guard,
                                Err(_) => return,
                            }
                        }
                        if g.closed {
                            break;
                        }
                        g.pending.pop_front()
                    };
                    if let Some((item_id, path, hash)) = task {
                        let (bgra, size) = load_thumb_or_icon(&path, &mut wic).unwrap_or((None, (0, 0)));
                        bus.push(AppEvent::ShelfThumbReady {
                            item_id,
                            hash,
                            bgra,
                            size,
                        });
                    }
                }
                CoUninitialize();
            })
            .ok();
    }
}

pub fn normalize_input_path(raw: &str) -> String {
    raw.trim().trim_matches('"').to_string()
}

pub fn build_shelf_item(
    id: u64,
    path: String,
    source_kind: ShelfSourceKind,
    added_order: u64,
) -> Option<ShelfItem> {
    let p = Path::new(&path);
    let meta = fs::metadata(p).ok();
    let available = meta.is_some();
    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let size_bytes = meta.as_ref().filter(|m| !m.is_dir()).map(|m| m.len()).unwrap_or(0);
    let name = p
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&path)
        .to_string();
    let ext_label = derive_ext_label(p, is_dir, source_kind);
    let size_label = if !available {
        "Missing".to_string()
    } else {
        format_size(size_bytes, is_dir)
    };
    let mut h = DefaultHasher::new();
    path.to_ascii_lowercase().hash(&mut h);
    size_bytes.hash(&mut h);
    is_dir.hash(&mut h);

    Some(ShelfItem {
        id,
        path,
        name,
        ext_label,
        is_dir,
        size_bytes,
        size_label,
        pinned: false,
        available,
        source_kind,
        added_order,
        thumb_hash: h.finish(),
        thumb_bgra: None,
        thumb_size: (0, 0),
    })
}

pub fn derive_ext_label(p: &Path, is_dir: bool, source_kind: ShelfSourceKind) -> String {
    if source_kind == ShelfSourceKind::ClipboardTemp {
        return "CLIP".to_string();
    }
    if is_dir {
        return "FOLDER".to_string();
    }
    p.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(6).collect())
        .unwrap_or_else(|| "FILE".to_string())
}

pub fn format_size(bytes: u64, is_dir: bool) -> String {
    if is_dir {
        return "Folder".to_string();
    }
    if bytes < 1024 {
        return format!("{} B", bytes);
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{:.0} KB", kb);
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{:.1} MB", mb);
    }
    let gb = mb / 1024.0;
    format!("{:.2} GB", gb)
}

pub fn sort_shelf_items(items: &mut [ShelfItem]) {
    items.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.added_order.cmp(&a.added_order))
    });
}

fn cleanup_temp_item(item: &ShelfItem) {
    if item.source_kind != ShelfSourceKind::ClipboardTemp {
        return;
    }
    let p = Path::new(&item.path);
    let temp_dir = FileShelfEngine::temp_dir_path();
    // Strictly guard so ONLY files inside xflot's dedicated temp folder can ever be unlinked
    if p.starts_with(&temp_dir) && p.is_file() {
        let _ = fs::remove_file(p);
    }
}

struct ClipboardCloseGuard;
impl Drop for ClipboardCloseGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

unsafe fn copy_hglobal_bytes(hmem: windows::Win32::Foundation::HGLOBAL, max_bytes: usize) -> Option<Vec<u8>> {
    if hmem.0.is_null() {
        return None;
    }
    let sz = GlobalSize(hmem);
    if sz == 0 || sz > max_bytes {
        return None;
    }
    let ptr = GlobalLock(hmem) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let out = std::slice::from_raw_parts(ptr, sz).to_vec();
    let _ = GlobalUnlock(hmem);
    Some(out)
}

fn next_temp_png_path() -> Option<PathBuf> {
    let dir = FileShelfEngine::temp_dir_path();
    fs::create_dir_all(&dir).ok()?;
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Some(dir.join(format!("clip_{}.png", ms)))
}

fn write_temp_clipboard_png(bytes: &[u8]) -> Option<String> {
    let path = next_temp_png_path()?;
    fs::write(&path, bytes).ok()?;
    Some(path.to_string_lossy().to_string())
}

unsafe fn encode_dib_to_temp_png(dib: &[u8]) -> Option<String> {
    if dib.len() < 40 {
        return None;
    }
    let bi_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
    let palette_entries = if bpp <= 8 {
        if clr_used > 0 { clr_used } else { 1u32 << bpp }
    } else {
        0
    };
    let header_off = 14u32.saturating_add(bi_size).saturating_add(palette_entries * 4);
    let file_size = 14u32.saturating_add(dib.len() as u32);

    let mut bmp_bytes = Vec::with_capacity(file_size as usize);
    bmp_bytes.extend_from_slice(b"BM");
    bmp_bytes.extend_from_slice(&file_size.to_le_bytes());
    bmp_bytes.extend_from_slice(&0u32.to_le_bytes());
    bmp_bytes.extend_from_slice(&header_off.to_le_bytes());
    bmp_bytes.extend_from_slice(dib);

    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    let stream: IStream = SHCreateMemStream(Some(&bmp_bytes))?;
    let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
    let frame = decoder.GetFrame(0).ok()?;

    let out_path = next_temp_png_path()?;
    let wide: Vec<u16> = out_path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let out_stream = wic.CreateStream().ok()?;
    // GENERIC_WRITE = 0x40000000
    out_stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), 0x4000_0000).ok()?;
    let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).ok()?;
    encoder.Initialize(&out_stream, windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache).ok()?;
    let mut enc_frame = None;
    let mut bag = None;
    encoder.CreateNewFrame(&mut enc_frame, &mut bag).ok()?;
    let enc_frame = enc_frame?;
    enc_frame.Initialize(bag.as_ref()).ok()?;
    enc_frame.WriteSource(&frame, std::ptr::null()).ok()?;
    enc_frame.Commit().ok()?;
    encoder.Commit().ok()?;

    Some(out_path.to_string_lossy().to_string())
}

fn is_image_ext(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "ico" | "tif" | "tiff"
    )
}

unsafe fn load_thumb_or_icon(
    path: &str,
    wic_slot: &mut Option<IWICImagingFactory>,
) -> Option<(Option<Vec<u8>>, (u32, u32))> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_dir() && meta.len() > 0 && meta.len() <= MAX_IMAGE_PREVIEW_BYTES && is_image_ext(path) {
        if let Some(res) = load_scaled_image_thumb(path, wic_slot) {
            return Some((Some(res.0), res.1));
        }
    }
    let hstr = HSTRING::from(path);
    let item: IShellItem = SHCreateItemFromParsingName(&hstr, None).ok()?;
    let factory: IShellItemImageFactory = item.cast().ok()?;
    let hbmp = factory
        .GetImage(
            SIZE {
                cx: THUMB_DIM as i32,
                cy: THUMB_DIM as i32,
            },
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
        )
        .ok()?;
    let res = hbitmap_to_pbgra(hbmp)?;
    Some((Some(res.0), res.1))
}

unsafe fn load_scaled_image_thumb(
    path: &str,
    wic_slot: &mut Option<IWICImagingFactory>,
) -> Option<(Vec<u8>, (u32, u32))> {
    if wic_slot.is_none() {
        *wic_slot = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
    }
    let wic = wic_slot.as_ref()?;
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let decoder = wic
        .CreateDecoderFromFilename(
            PCWSTR(wide.as_ptr()),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;
    let mut sw = 0u32;
    let mut sh = 0u32;
    frame.GetSize(&mut sw, &mut sh).ok()?;
    if sw == 0 || sh == 0 {
        return None;
    }

    let scale = (THUMB_DIM as f32 / sw.max(sh) as f32).min(1.0);
    let tw = ((sw as f32 * scale).round() as u32).clamp(1, THUMB_DIM);
    let th = ((sh as f32 * scale).round() as u32).clamp(1, THUMB_DIM);

    let scaler = wic.CreateBitmapScaler().ok()?;
    scaler
        .Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)
        .ok()?;

    let conv = wic.CreateFormatConverter().ok()?;
    conv.Initialize(
        &scaler,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapDitherTypeNone,
        None,
        0.0,
        WICBitmapPaletteTypeMedianCut,
    )
    .ok()?;

    let mut pixels = vec![0u8; (tw * th * 4) as usize];
    conv.CopyPixels(std::ptr::null(), tw * 4, &mut pixels).ok()?;
    Some((pixels, (tw, th)))
}

unsafe fn hbitmap_to_pbgra(hbmp: HBITMAP) -> Option<(Vec<u8>, (u32, u32))> {
    let mut bm = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(hbmp.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut _),
    ) == 0
    {
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        return None;
    }
    let w = bm.bmWidth.max(0) as u32;
    let h = bm.bmHeight.max(0) as u32;
    if w == 0 || h == 0 || w > 256 || h > 256 {
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        return None;
    }
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let hdc = CreateCompatibleDC(None);
    let rows = GetDIBits(
        hdc,
        hbmp,
        0,
        h,
        Some(pixels.as_mut_ptr().cast()),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(hdc);
    let _ = DeleteObject(HGDIOBJ(hbmp.0));
    if rows == 0 {
        return None;
    }

    let any_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
    if !any_alpha {
        let any_rgb = pixels.chunks_exact(4).any(|p| p[0] > 2 || p[1] > 2 || p[2] > 2);
        if !any_rgb {
            return None;
        }
        for p in pixels.chunks_exact_mut(4) {
            if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                p[3] = 255;
            }
        }
    } else {
        let is_straight = pixels
            .chunks_exact(4)
            .any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
        if is_straight {
            for p in pixels.chunks_exact_mut(4) {
                let a = p[3] as u16;
                p[0] = ((p[0] as u16 * a + 127) / 255) as u8;
                p[1] = ((p[1] as u16 * a + 127) / 255) as u8;
                p[2] = ((p[2] as u16 * a + 127) / 255) as u8;
            }
        }
    }
    Some((pixels, (w, h)))
}

// ---------------------------------------------------------------------------
// Native Windows OLE Drag-Out (`DoDragDrop` with `CF_HDROP` `IDataObject`)
// ---------------------------------------------------------------------------

#[implement(IEnumFORMATETC)]
struct SingleFormatEnum {
    fmt: FORMATETC,
    done: std::sync::atomic::AtomicBool,
}

impl IEnumFORMATETC_Impl for SingleFormatEnum_Impl {
    fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> windows::core::HRESULT {
        if celt == 0 || rgelt.is_null() {
            return windows::Win32::Foundation::E_INVALIDARG;
        }
        let was_done = self.done.swap(true, std::sync::atomic::Ordering::AcqRel);
        unsafe {
            if was_done {
                if !pceltfetched.is_null() {
                    *pceltfetched = 0;
                }
                S_FALSE
            } else {
                *rgelt = self.fmt;
                if !pceltfetched.is_null() {
                    *pceltfetched = 1;
                }
                if celt == 1 { S_OK } else { S_FALSE }
            }
        }
    }

    fn Skip(&self, celt: u32) -> Result<()> {
        if celt > 0 {
            self.done.store(true, std::sync::atomic::Ordering::Release);
        }
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        self.done.store(false, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumFORMATETC> {
        Ok(SingleFormatEnum {
            fmt: self.fmt,
            done: std::sync::atomic::AtomicBool::new(
                self.done.load(std::sync::atomic::Ordering::Acquire),
            ),
        }
        .into())
    }
}

#[implement(IDataObject)]
struct FileDropDataObject {
    paths: Vec<String>,
}

impl FileDropDataObject {
    fn hdrop_format() -> FORMATETC {
        FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }

    fn matches_hdrop(p: *const FORMATETC) -> bool {
        if p.is_null() {
            return false;
        }
        unsafe {
            (*p).cfFormat == CF_HDROP.0 && ((*p).tymed & (TYMED_HGLOBAL.0 as u32)) != 0
        }
    }
}

impl IDataObject_Impl for FileDropDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
        if !FileDropDataObject::matches_hdrop(pformatetcin) {
            return Err(DV_E_FORMATETC.into());
        }
        let mut wide_chars: Vec<u16> = Vec::new();
        for p in &self.paths {
            wide_chars.extend(p.encode_utf16());
            wide_chars.push(0);
        }
        wide_chars.push(0);

        let df_size = std::mem::size_of::<DROPFILES>();
        let total = df_size + wide_chars.len() * 2;
        unsafe {
            let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total)?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                return Err(E_UNEXPECTED.into());
            }
            let df = DROPFILES {
                pFiles: df_size as u32,
                pt: POINT::default(),
                fNC: FALSE,
                fWide: TRUE,
            };
            std::ptr::copy_nonoverlapping(&df as *const DROPFILES as *const u8, ptr, df_size);
            std::ptr::copy_nonoverlapping(
                wide_chars.as_ptr() as *const u8,
                ptr.add(df_size),
                wide_chars.len() * 2,
            );
            let _ = GlobalUnlock(hmem);

            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: ManuallyDrop::new(None),
            })
        }
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> windows::core::HRESULT {
        if FileDropDataObject::matches_hdrop(pformatetc) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, pformatetcout: *mut FORMATETC) -> windows::core::HRESULT {
        if !pformatetcout.is_null() {
            unsafe {
                (*pformatetcout).ptd = std::ptr::null_mut();
            }
        }
        windows::Win32::Foundation::DATA_S_SAMEFORMATETC
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> Result<IEnumFORMATETC> {
        if dwdirection == 1 {
            Ok(SingleFormatEnum {
                fmt: FileDropDataObject::hdrop_format(),
                done: std::sync::atomic::AtomicBool::new(false),
            }
            .into())
        } else {
            Err(E_NOTIMPL.into())
        }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Option<&IAdviseSink>) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

#[implement(IDropSource)]
struct ShelfDropSource;

impl IDropSource_Impl for ShelfDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> windows::core::HRESULT {
        if fescapepressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        // MK_LBUTTON = 0x0001
        if (grfkeystate.0 & 0x0001) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> windows::core::HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Runs a native Windows OLE `DoDragDrop` extraction for the staged path(s).
/// Returns true if the target accepted the drop.
pub fn start_native_drag_out(paths: Vec<String>) -> bool {
    if paths.is_empty() {
        return false;
    }
    let data_obj: IDataObject = FileDropDataObject { paths }.into();
    let drop_src: IDropSource = ShelfDropSource.into();
    let mut effect = DROPEFFECT(0);
    unsafe {
        let hr = DoDragDrop(
            &data_obj,
            &drop_src,
            DROPEFFECT_COPY | DROPEFFECT_LINK,
            &mut effect,
        );
        hr == DRAGDROP_S_DROP
    }
}

/// Helper used by `IDropTarget::DragEnter` / `Drop` to inspect and extract `CF_HDROP` paths.
pub unsafe fn extract_hdrop_from_data_object(obj: &IDataObject) -> Vec<String> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut out = Vec::new();
    if let Ok(mut stg) = obj.GetData(&fmt) {
        let hdrop = HDROP(stg.u.hGlobal.0 as *mut _);
        if !hdrop.0.is_null() {
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            let mut buf = [0u16; 520];
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, Some(&mut buf));
                if len > 0 {
                    out.push(String::from_utf16_lossy(&buf[..len as usize]));
                }
            }
        }
        ReleaseStgMedium(&mut stg);
    }
    out
}

pub unsafe fn data_object_has_files(obj: &IDataObject) -> bool {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    obj.QueryGetData(&fmt) == S_OK
}

pub unsafe fn pointl_to_client_dip(hwnd: HWND, pt: &POINTL) -> (f32, f32) {
    let mut p = POINT { x: pt.x, y: pt.y };
    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p);
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as f32;
    let scale = dpi / 96.0;
    (p.x as f32 / scale, p.y as f32 / scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::ShelfViewMode;

    #[test]
    fn duplicate_paths_deduplicated_and_original_refs_never_deleted() {
        let dir = std::env::temp_dir().join("xflot_shelf_test_refs");
        let _ = fs::create_dir_all(&dir);
        let orig = dir.join("sample_doc.txt");
        fs::write(&orig, b"hello").unwrap();
        let orig_str = orig.to_string_lossy().to_string();

        let bus = EventBus::new();
        let mut engine = FileShelfEngine::new(bus);
        let mut view = FileTrayView::default();
        let mut cfg = FileShelfConfig::default();
        cfg.persist_items = false;

        let s1 = engine.stage_paths(std::slice::from_ref(&orig_str), ShelfSourceKind::OriginalRef, &cfg, &mut view);
        assert_eq!(s1.added, 1);
        assert_eq!(view.len(), 1);
        assert_eq!(view.items[0].ext_label, "TXT");

        // Duplicate staging (even case-variant) bumps instead of duplicating
        let upper = orig_str.to_ascii_uppercase();
        let s2 = engine.stage_paths(&[upper], ShelfSourceKind::OriginalRef, &cfg, &mut view);
        assert_eq!(s2.added, 0);
        assert_eq!(s2.bumped, 1);
        assert_eq!(view.len(), 1);

        // Removing or clearing MUST NEVER delete the user's original file!
        let id = view.items[0].id;
        assert!(engine.remove_item(id, &cfg, &mut view));
        assert!(view.is_empty());
        assert!(orig.exists(), "Original file must never be deleted on shelf removal");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_items_survive_clear_and_clipboard_temp_cleaned_safely() {
        let dir = std::env::temp_dir().join("xflot_shelf_test_pin");
        let _ = fs::create_dir_all(&dir);
        let f1 = dir.join("keep.pdf");
        fs::write(&f1, b"pdf").unwrap();

        let temp_file = write_temp_clipboard_png(b"fake-png").unwrap();
        assert!(Path::new(&temp_file).exists());

        let bus = EventBus::new();
        let mut engine = FileShelfEngine::new(bus);
        let mut view = FileTrayView::default();
        let mut cfg = FileShelfConfig::default();
        cfg.persist_items = false;

        engine.stage_paths(&[f1.to_string_lossy().to_string()], ShelfSourceKind::OriginalRef, &cfg, &mut view);
        engine.stage_paths(std::slice::from_ref(&temp_file), ShelfSourceKind::ClipboardTemp, &cfg, &mut view);
        assert_eq!(view.len(), 2);

        let keep_id = view.items.iter().find(|i| i.name == "keep.pdf").unwrap().id;
        engine.toggle_pin(keep_id, &cfg, &mut view);

        // Clear keeps pinned items and deletes unpinned ClipboardTemp file
        engine.clear_shelf(&cfg, &mut view);
        assert_eq!(view.len(), 1);
        assert_eq!(view.items[0].name, "keep.pdf");
        assert!(!Path::new(&temp_file).exists(), "Clipboard temp file should be cleaned on clear");
        assert!(f1.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn virtualization_capacity_and_size_formatting() {
        assert_eq!(format_size(512, false), "512 B");
        assert_eq!(format_size(4096, false), "4 KB");
        assert_eq!(format_size(2 * 1024 * 1024 + 256 * 1024, false), "2.2 MB");
        assert_eq!(format_size(2 * 1024 * 1024 + 310 * 1024, false), "2.3 MB");
        assert_eq!(format_size(0, true), "Folder");

        let mut view = FileTrayView::default();
        view.view_mode = ShelfViewMode::Grid;
        assert_eq!(view.visible_capacity(), 6);
        view.view_mode = ShelfViewMode::List;
        assert_eq!(view.visible_capacity(), 4);
    }

    #[test]
    fn persisted_shelf_roundtrip_prunes_missing_files() {
        let dir = std::env::temp_dir().join("xflot_shelf_test_persist");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let keep_file = dir.join("stay.txt");
        let gone_file = dir.join("vanished.txt");
        fs::write(&keep_file, b"stay").unwrap();
        fs::write(&gone_file, b"gone").unwrap();
        let store_path = dir.join("shelf.toml");

        let cfg = FileShelfConfig::default();
        assert_eq!(cfg.view_mode, ShelfViewMode::Grid);
        assert!(cfg.persist_items);
        assert!(cfg.auto_expand_on_drag);

        let bus1 = EventBus::new();
        let mut engine1 = FileShelfEngine::new(bus1);
        let mut view1 = FileTrayView::default();
        engine1.stage_paths(
            &[
                keep_file.to_string_lossy().to_string(),
                gone_file.to_string_lossy().to_string(),
            ],
            ShelfSourceKind::OriginalRef,
            &cfg,
            &mut view1,
        );
        let keep_id = view1.items.iter().find(|i| i.name == "stay.txt").unwrap().id;
        engine1.toggle_pin(keep_id, &cfg, &mut view1);
        engine1.save_persisted_to(&store_path, &cfg, &view1);

        // Simulate missing file before restart
        fs::remove_file(&gone_file).unwrap();

        let bus2 = EventBus::new();
        let mut engine2 = FileShelfEngine::new(bus2);
        let mut view2 = FileTrayView::default();
        engine2.load_persisted_from(&store_path, &cfg, &mut view2);
        assert_eq!(view2.len(), 1);
        assert_eq!(view2.items[0].name, "stay.txt");
        assert!(view2.items[0].pinned);

        let _ = fs::remove_dir_all(&dir);
    }
}
