//! Repo Atlas desktop: the web viewer, the same page `repo-atlas pack` writes, in the system's
//! webview (WebKitGTK on Linux, WKWebView on macOS, WebView2 on Windows). The page is made in
//! memory and served under the app's own address (atlas://localhost/, or http://atlas.localhost/
//! on Windows), and the viewer runs its WebAssembly engine as it does in a browser. A page made
//! from a JSON file is also kept in the OS cache folder for the next time that file opens.
//!
//! `repo-atlas-desktop [file]`: an atlas JSON file or a page from `repo-atlas pack`. Without one
//! the window asks for a file; a file dropped on the window opens too. The File menu goes back to
//! that page (Ctrl+O), opens one of the last files again, reloads the file shown (Ctrl+R) and quits.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, bail};
use serde::Deserialize as _;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tauri::http::{Response, StatusCode, header};
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::webview::PageLoadEvent;
use tauri::{
    AppHandle, DragDropEvent, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent, Wry,
};

const OPEN_PAGE: &str = include_str!("open.html");

#[cfg(any(windows, target_os = "android"))]
const BASE: &str = "http://atlas.localhost/";
#[cfg(not(any(windows, target_os = "android")))]
const BASE: &str = "atlas://localhost/";

#[derive(Default)]
struct Shown {
    /// the viewer page of the open file
    page: Option<Arc<Vec<u8>>>,
    /// the file's name, for the window title
    name: String,
    /// where it was read from (None for a file chosen on the open page)
    path: Option<PathBuf>,
    /// a file named on the command line, read while the window opens
    loading: Option<std::thread::JoinHandle<()>>,
    /// why the last file did not open, shown on the open page
    error: Option<String>,
}

/// A test hook: `REPO_ATLAS_PROBE` names a script run in each page once it has loaded. When the
/// script's value is not `undefined`, it is written to `REPO_ATLAS_PROBE_OUT` with the times
/// (ms from the start of the process) the page called `__atlasMark(name)`, and the app ends.
struct Probe {
    script: String,
    out: PathBuf,
    start: Instant,
    marks: Mutex<Vec<(String, u128)>>,
    done: AtomicBool,
}

struct App {
    shown: Mutex<Shown>,
    probe: Option<Probe>,
    /// where pages made from JSON files are kept (None when the OS has no cache folder)
    cache: OnceLock<Option<PathBuf>>,
    /// pages being written to the cache
    writing: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// the files opened last, and where they are kept
    recent: Arc<Mutex<Recent>>,
    /// the File menu's list of them, once the window has its menu
    menu: OnceLock<(AppHandle, Submenu<Wry>)>,
}

#[derive(Default)]
struct Recent {
    paths: Vec<PathBuf>,
    /// None until the app's config folder is known
    file: Option<PathBuf>,
}

/// The files opened last, newest first: a JSON list of paths in the app's config folder.
mod recent {
    use std::path::{Path, PathBuf};

    pub const MAX: usize = 8;

    /// The list kept in `file`; nothing when it is missing or not such a list.
    pub fn read(file: &Path) -> Vec<PathBuf> {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let list: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
        let mut out: Vec<PathBuf> = Vec::new();
        for p in list.into_iter().map(PathBuf::from) {
            if !out.contains(&p) && out.len() < MAX {
                out.push(p);
            }
        }
        out
    }

    /// Puts `path` (made absolute) first, once, keeping at most `MAX`.
    pub fn add(list: &mut Vec<PathBuf>, path: &Path) {
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        list.retain(|p| *p != path);
        list.insert(0, path);
        list.truncate(MAX);
    }

    pub fn write(file: &Path, list: &[PathBuf]) -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let names: Vec<_> = list.iter().map(|p| p.to_string_lossy()).collect();
        let json = serde_json::to_string_pretty(&names).map_err(std::io::Error::other)?;
        let tmp = file.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, json + "\n")?;
        std::fs::rename(&tmp, file)
    }
}

/// Pages made from atlas JSON files, kept in the OS cache folder so that an unchanged file opens
/// again without being parsed, checked and packed. One file per opened path; its first lines are
/// the key (this app and its viewer, the file's canonical path, size and modification time), and a
/// page whose key differs is removed when that path opens again, and made again. The folder keeps
/// at most `MAX_PAGES` pages and `MAX_BYTES` bytes: the pages used longest ago go first.
mod cache {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    pub const MAX_PAGES: usize = 16;
    pub const MAX_BYTES: u64 = 1 << 30;

    /// The limits, which `REPO_ATLAS_CACHE_PAGES` and `REPO_ATLAS_CACHE_BYTES` change (for tests).
    pub fn limits() -> (usize, u64) {
        let var = |name| std::env::var(name).ok().and_then(|s| s.parse().ok());
        (
            var("REPO_ATLAS_CACHE_PAGES").map_or(MAX_PAGES, |n: u64| n as usize),
            var("REPO_ATLAS_CACHE_BYTES").unwrap_or(MAX_BYTES),
        )
    }

    /// Removes pages from `dir`, oldest use first, until at most `pages` and `bytes` are left.
    /// `keep` (the page just written) stays even when it alone is over. Pages being written by an
    /// app that ended without finishing (a day old) go too. Returns how many pages were removed.
    pub fn prune(dir: &Path, keep: &Path, pages: usize, bytes: u64) -> usize {
        let Ok(list) = std::fs::read_dir(dir) else {
            return 0;
        };
        let now = SystemTime::now();
        let mut found = Vec::new();
        for e in list.flatten() {
            let path = e.path();
            let Ok(meta) = e.metadata() else { continue };
            let time = meta.modified().unwrap_or(UNIX_EPOCH);
            let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("");
            if ext == "page" {
                found.push((path == keep, time, meta.len(), path));
            } else if ext.starts_with("tmp")
                && now.duration_since(time).unwrap_or_default() > Duration::from_secs(86_400)
            {
                let _ = std::fs::remove_file(&path);
            }
        }
        // the one to keep first, then the newest
        found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let (mut n, mut total, mut removed) = (0, 0u64, 0);
        for (kept, _, len, path) in found {
            if kept || (n < pages && total + len <= bytes) {
                n += 1;
                total += len;
            } else if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    pub struct Entry {
        file: PathBuf,
        key: String,
    }

    /// This build: the version, the executable's size and time, the viewer it packs.
    fn app_id() -> String {
        let exe = std::env::current_exe().and_then(std::fs::metadata).ok();
        let (len, time) = exe.map_or((0, Default::default()), |m| {
            let t = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            (m.len(), t.unwrap_or_default())
        });
        format!(
            "{} exe {len} {}.{:09} viewer {}",
            env!("CARGO_PKG_VERSION"),
            time.as_secs(),
            time.subsec_nanos(),
            env!("ATLAS_VIEWER_HASH")
        )
    }

    pub fn entry(dir: &Path, path: &Path) -> Option<Entry> {
        let canon = std::fs::canonicalize(path).ok()?;
        let meta = std::fs::metadata(&canon).ok()?;
        let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let key = format!(
            "repo-atlas-desktop page\napp {}\nfile {}\nsize {}\nmtime {}.{:09}\n\n",
            app_id(),
            canon.display(),
            meta.len(),
            mtime.as_secs(),
            mtime.subsec_nanos()
        );
        let mut h = DefaultHasher::new();
        canon.hash(&mut h);
        Some(Entry {
            file: dir.join(format!("{:016x}.page", h.finish())),
            key,
        })
    }

    impl Entry {
        /// The kept page, when its key is this one; one with another key is removed. A page read
        /// counts as just used.
        pub fn read(&self) -> Option<Vec<u8>> {
            let mut bytes = std::fs::read(&self.file).ok()?;
            if !bytes.starts_with(self.key.as_bytes()) {
                let _ = std::fs::remove_file(&self.file);
                return None;
            }
            if let Ok(f) = std::fs::File::options().write(true).open(&self.file) {
                let _ = f.set_modified(SystemTime::now());
            }
            bytes.drain(..self.key.len());
            Some(bytes)
        }

        pub fn file(&self) -> &Path {
            &self.file
        }

        /// Keeps `page`: written next to the entry and renamed, so a reader sees all or nothing.
        pub fn write(&self, page: &[u8]) -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = self
                .file
                .with_extension(format!("tmp{}", std::process::id()));
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(self.key.as_bytes())?;
            f.write_all(page)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &self.file).inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
        }
    }
}

impl App {
    fn mark(&self, name: &str) {
        if let Some(p) = &self.probe {
            let t = p.start.elapsed().as_millis();
            p.marks.lock().expect("marks").push((name.to_string(), t));
        }
    }

    /// Puts `path` first among the recent files and in the menu.
    fn remember(&self, path: &Path) {
        let mut r = self.recent.lock().expect("recent");
        recent::add(&mut r.paths, path);
        if let Some(file) = &r.file {
            let _ = recent::write(file, &r.paths);
        }
        drop(r);
        if let Some((handle, list)) = self.menu.get() {
            let (recent, h, list) = (self.recent.clone(), handle.clone(), list.clone());
            // the menu is changed on the window's thread, with the list as it is then
            let _ = handle.run_on_main_thread(move || {
                let paths = recent.lock().expect("recent").paths.clone();
                let _ = fill_recent(&h, &list, &paths);
            });
        }
    }
}

/// The File menu's recent files: each path, greyed out when the file is no longer there.
fn fill_recent(handle: &AppHandle, list: &Submenu<Wry>, paths: &[PathBuf]) -> tauri::Result<()> {
    while list.remove_at(0)?.is_some() {}
    if paths.is_empty() {
        let none = MenuItem::with_id(handle, "recent-none", "(없음)", false, None::<&str>)?;
        return list.append(&none);
    }
    for (i, p) in paths.iter().enumerate() {
        let there = p.is_file();
        // a single & marks the access key in a menu label
        let mut label = format!("{}  {}", i + 1, p.display()).replace('&', "&&");
        if !there {
            label.push_str("  (없음)");
        }
        let item = MenuItem::with_id(handle, format!("recent:{i}"), label, there, None::<&str>)?;
        list.append(&item)?;
    }
    Ok(())
}

/// Whether the file starts as a page from `repo-atlas pack` does (else it is read as JSON).
fn is_html(start: &[u8]) -> bool {
    String::from_utf8_lossy(&start[..start.len().min(64)])
        .to_ascii_lowercase()
        .trim_start()
        .starts_with("<!doctype html")
}

/// The first bytes of a file, to tell a page from JSON without reading all of it.
fn file_start(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        let _ = f.take(64).read_to_end(&mut buf);
    }
    buf
}

/// An atlas JSON file is checked and packed; a page from `repo-atlas pack` is shown as it is.
/// For a JSON file the data comes back too, for the page cache.
fn page_for(
    app: &App,
    name: &str,
    bytes: Vec<u8>,
) -> anyhow::Result<(Vec<u8>, Option<atlas_model::Atlas>)> {
    if is_html(&bytes) {
        let text = std::str::from_utf8(&bytes).with_context(|| format!("{name}: UTF-8이 아님"))?;
        if !text.contains(r#"<script id="atlas-data""#) {
            bail!("{name}: repo-atlas pack으로 만든 HTML이 아님");
        }
        return Ok((bytes, None));
    }
    let data: serde_json::Value =
        serde_json::from_slice(&bytes).with_context(|| format!("{name}: JSON으로 읽지 못함"))?;
    drop(bytes);
    app.mark("json");
    // the check and the packing both only read the data: side by side
    let (report, html) = std::thread::scope(|s| {
        let check = s.spawn(|| atlas_model::validate(&data));
        let html = atlas_model::Atlas::deserialize(&data)
            .with_context(|| format!("{name}: 데이터 읽기"))
            .and_then(|atlas| {
                let html = atlas_pack::pack_atlas(
                    &atlas_pack::Viewer::embedded(),
                    &atlas,
                    atlas_pack::Level::Quickest,
                )?;
                Ok((html, atlas))
            });
        app.mark("packed");
        (check.join().expect("check"), html)
    });
    app.mark("checked");
    if !report.ok() {
        let mut msg = format!("{name}: 데이터 오류 {}건", report.errors.len());
        for e in report.errors.iter().take(8) {
            msg.push_str(&format!("\n{}  {}", e.code, e.message));
        }
        if report.errors.len() > 8 {
            msg.push_str("\n…");
        }
        msg.push_str("\nrepo-atlas validate로 확인하세요.");
        bail!(msg);
    }
    let (html, atlas) = html?;
    Ok((html.into_bytes(), Some(atlas)))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Reads and packs `path` and keeps it as the page to show, and among the recent files; on failure
/// keeps the reason. A JSON file's page comes from the cache in `cache_dir` when the file has not
/// changed, and goes there when it is made (the cache is then cut to its limits).
fn load(app: &App, path: &Path, cache_dir: Option<&Path>) -> bool {
    let name = file_name(path);
    let entry = cache_dir
        .filter(|_| !is_html(&file_start(path)))
        .and_then(|d| cache::entry(d, path));
    let kept = entry.as_ref().and_then(|e| e.read()).map(|page| {
        app.mark("cached");
        Arc::new(page)
    });
    let made = match kept {
        Some(page) => Ok(page),
        None => std::fs::read(path)
            .with_context(|| format!("{} 읽기 실패", path.display()))
            .and_then(|bytes| {
                app.mark("read");
                page_for(app, &name, bytes)
            })
            .map(|(page, atlas)| {
                if let (Some(e), Some(atlas)) = (entry, atlas) {
                    // the page shown now is packed for speed; the kept one as `repo-atlas pack`
                    // packs it, smaller and so quicker for the webview to start, off the way to
                    // the window (the app waits for it when it ends)
                    let job = std::thread::spawn(move || {
                        let page = atlas_pack::pack_atlas(
                            &atlas_pack::Viewer::embedded(),
                            &atlas,
                            atlas_pack::Level::Smallest,
                        );
                        if let Ok(page) = page
                            && e.write(page.as_bytes()).is_ok()
                            && let Some(dir) = e.file().parent()
                        {
                            let (pages, bytes) = cache::limits();
                            cache::prune(dir, e.file(), pages, bytes);
                        }
                    });
                    app.writing.lock().expect("writing").push(job);
                }
                Arc::new(page)
            }),
    };
    let mut shown = app.shown.lock().expect("state");
    match made {
        Ok(page) => {
            shown.page = Some(page);
            shown.name = name;
            shown.path = Some(path.to_path_buf());
            shown.error = None;
            drop(shown);
            app.remember(path);
            true
        }
        Err(e) => {
            shown.error = Some(format!("{e:#}"));
            false
        }
    }
}

fn html(body: Cow<'static, [u8]>) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .expect("response")
}

fn text(status: StatusCode, body: String) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Cow::Owned(body.into_bytes()))
        .expect("response")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn serve(
    handle: &AppHandle,
    app: &App,
    req: tauri::http::Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    match (req.method().as_str(), path.as_str()) {
        ("GET", "/") if query == "open" => {
            // the File menu's 열기: the open page, with a way back to the file shown
            let shown = app.shown.lock().expect("state");
            let back = match &shown.page {
                Some(_) => format!(
                    "<a class=\"back\" href=\"/\">{} 화면으로 돌아가기</a>",
                    escape(&shown.name)
                ),
                None => String::new(),
            };
            html(Cow::Owned(
                OPEN_PAGE.replace("<!--BACK-->", &back).into_bytes(),
            ))
        }
        ("GET", "/") => {
            let loading = app.shown.lock().expect("state").loading.take();
            if let Some(job) = loading {
                let _ = job.join();
            }
            let shown = app.shown.lock().expect("state");
            match &shown.page {
                Some(page) => {
                    if let Some(w) = handle.get_webview_window("main") {
                        let _ = w.set_title(&format!("{} - Repo Atlas", shown.name));
                    }
                    let page = page.clone();
                    drop(shown);
                    app.mark("page");
                    html(Cow::Owned(page.as_ref().clone()))
                }
                None => {
                    let msg = shown.error.as_deref().map(escape).unwrap_or_default();
                    html(Cow::Owned(
                        (OPEN_PAGE.replace("<!--STATUS-->", &msg))
                            .replace("<!--BACK-->", "")
                            .into_bytes(),
                    ))
                }
            }
        }
        ("POST", "/open") => {
            let name = req
                .headers()
                .get("x-file-name")
                .and_then(|v| v.to_str().ok())
                .map(percent_decode)
                .unwrap_or_else(|| "파일".to_string());
            // a file chosen on the open page comes without its path: not kept
            match page_for(app, &name, req.into_body()) {
                Ok((page, _)) => {
                    let mut shown = app.shown.lock().expect("state");
                    shown.page = Some(Arc::new(page));
                    shown.name = name;
                    shown.path = None;
                    shown.error = None;
                    text(StatusCode::OK, "ok".into())
                }
                Err(e) => text(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")),
            }
        }
        ("POST", "/open-path") => {
            // a path typed on the open page: opened as one given on the command line
            let path = PathBuf::from(String::from_utf8_lossy(req.body()).trim());
            let dir = app.cache.get().cloned().flatten();
            if load(app, &path, dir.as_deref()) {
                text(StatusCode::OK, "ok".into())
            } else {
                let msg = app.shown.lock().expect("state").error.clone();
                text(StatusCode::UNPROCESSABLE_ENTITY, msg.unwrap_or_default())
            }
        }
        ("GET", "/__mark") if app.probe.is_some() => {
            app.mark(&percent_decode(&query));
            text(StatusCode::OK, "ok".into())
        }
        ("POST", "/__probe") if app.probe.is_some() => {
            let p = app.probe.as_ref().expect("probe");
            let result: serde_json::Value =
                serde_json::from_slice(req.body()).unwrap_or(serde_json::Value::Null);
            let marks: serde_json::Map<String, serde_json::Value> = p
                .marks
                .lock()
                .expect("marks")
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::Value::from(*v as u64)))
                .collect();
            let out = serde_json::json!({ "marks": marks, "result": result });
            let _ = std::fs::write(&p.out, serde_json::to_string_pretty(&out).expect("json"));
            handle.exit(0);
            text(StatusCode::OK, "ok".into())
        }
        _ => text(StatusCode::NOT_FOUND, format!("{path}: 없음")),
    }
}

/// `%XX` sequences back to bytes (the file name header and the mark names are encoded by the page).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Opens a file dropped on the window or chosen in the File menu: a note on the page while it is
/// read, then the page again.
fn open_path(handle: AppHandle, app: Arc<App>, path: PathBuf) {
    let Some(w) = handle.get_webview_window("main") else {
        return;
    };
    let note = serde_json::to_string(&format!("{} 여는 중", file_name(&path))).expect("json");
    let _ = w.eval(format!(
        "(() => {{ let d = document.getElementById('atlas-opening'); if (!d) {{ d = document.createElement('div'); d.id = 'atlas-opening'; d.style.cssText = 'position:fixed;left:50%;top:16px;transform:translateX(-50%);z-index:99999;padding:8px 16px;border-radius:6px;background:#18202b;color:#fff;font:14px system-ui,sans-serif'; document.body.appendChild(d); }} d.textContent = {note}; }})()"
    ));
    std::thread::spawn(move || {
        let had_page = app.shown.lock().expect("state").page.is_some();
        let dir = app.cache.get().cloned().flatten();
        if load(&app, &path, dir.as_deref()) || !had_page {
            let _ = w.eval("location.replace('/')");
        } else {
            let msg = app
                .shown
                .lock()
                .expect("state")
                .error
                .clone()
                .unwrap_or_default();
            let msg = serde_json::to_string(&msg).expect("json");
            let _ = w.eval(format!(
                "document.getElementById('atlas-opening')?.remove(); alert({msg})"
            ));
        }
    });
}

/// The File menu: 열기 (the open page), 최근 파일, 다시 불러오기, 끝내기. The recent files are read
/// from the config folder here, after any file opened before (the one on the command line).
fn file_menu(handle: &AppHandle, app: &App) -> tauri::Result<Menu<Wry>> {
    let open = MenuItem::with_id(handle, "open", "열기…", true, Some("CmdOrCtrl+O"))?;
    let list = Submenu::with_id(handle, "recent", "최근 파일", true)?;
    let reload = MenuItem::with_id(handle, "reload", "다시 불러오기", true, Some("CmdOrCtrl+R"))?;
    let quit = MenuItem::with_id(handle, "quit", "끝내기", true, Some("CmdOrCtrl+Q"))?;
    let line = PredefinedMenuItem::separator(handle)?;
    let file = Submenu::with_items(
        handle,
        "파일(&F)",
        true,
        &[&open, &list, &reload, &line, &quit],
    )?;
    // set before the list is read: a file opened from now on fills the menu again itself
    let _ = app.menu.set((handle.clone(), list.clone()));
    let config = handle
        .path()
        .app_config_dir()
        .ok()
        .map(|d| d.join("recent.json"));
    let mut r = app.recent.lock().expect("recent");
    let early = std::mem::take(&mut r.paths);
    r.paths = config.as_deref().map(recent::read).unwrap_or_default();
    for p in early.iter().rev() {
        recent::add(&mut r.paths, p);
    }
    if !early.is_empty()
        && let Some(f) = &config
    {
        let _ = recent::write(f, &r.paths);
    }
    r.file = config;
    fill_recent(handle, &list, &r.paths)?;
    drop(r);
    Menu::with_items(handle, &[&file])
}

fn menu_event(handle: &AppHandle, app: &Arc<App>, event: &MenuEvent) {
    let Some(w) = handle.get_webview_window("main") else {
        return;
    };
    match event.id().as_ref() {
        "open" => {
            let _ = w.eval("location.replace('/?open')");
        }
        "reload" => match app.shown.lock().expect("state").path.clone() {
            Some(p) => open_path(handle.clone(), app.clone(), p),
            None => {
                let _ = w.eval("location.reload()");
            }
        },
        "quit" => handle.exit(0),
        id => {
            let i = id
                .strip_prefix("recent:")
                .and_then(|i| i.parse::<usize>().ok());
            let path = i.and_then(|i| app.recent.lock().expect("recent").paths.get(i).cloned());
            if let Some(p) = path {
                open_path(handle.clone(), app.clone(), p);
            }
        }
    }
}

fn main() {
    let start = Instant::now();
    let probe = std::env::var_os("REPO_ATLAS_PROBE").map(|script| {
        let script = std::fs::read_to_string(&script).expect("REPO_ATLAS_PROBE 읽기");
        let out = std::env::var_os("REPO_ATLAS_PROBE_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("probe-out.json"));
        Probe {
            script,
            out,
            start,
            marks: Mutex::new(Vec::new()),
            done: AtomicBool::new(false),
        }
    });
    let app = Arc::new(App {
        shown: Mutex::new(Shown::default()),
        probe,
        cache: OnceLock::new(),
        writing: Mutex::new(Vec::new()),
        recent: Arc::default(),
        menu: OnceLock::new(),
    });
    let ending = app.clone();
    let chosen = app.clone();
    // the cache folder comes from Tauri once the app is set up
    let (cache_tx, cache_rx) = std::sync::mpsc::channel::<Option<PathBuf>>();
    if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) {
        let app2 = app.clone();
        let job = std::thread::spawn(move || {
            // a page needs no cache: read it without waiting
            let dir = if is_html(&file_start(&path)) {
                None
            } else {
                cache_rx.recv().ok().flatten()
            };
            load(&app2, &path, dir.as_deref());
        });
        app.shown.lock().expect("state").loading = Some(job);
    }
    let served = app.clone();
    let loaded = app.clone();
    let dropped = app.clone();
    tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol("atlas", move |ctx, req, responder| {
            let handle = ctx.app_handle().clone();
            let app = served.clone();
            // packing a large file takes seconds: off the window's thread
            std::thread::spawn(move || responder.respond(serve(&handle, &app, req)));
        })
        .on_page_load(move |webview, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            if let Some(p) = &loaded.probe {
                if p.done.load(Ordering::SeqCst) {
                    return;
                }
                let _ = webview.eval(format!(
                    "(async () => {{ window.__atlasMark = n => fetch('/__mark?' + encodeURIComponent(n)); let v; try {{ v = await ({}); }} catch (e) {{ v = {{ error: String(e && e.stack || e) }}; }} if (v !== undefined) await fetch('/__probe', {{ method: 'POST', body: JSON.stringify(v) }}); }})()",
                    p.script.trim().trim_end_matches(';')
                ));
            }
        })
        .on_menu_event(move |handle, event| menu_event(handle, &chosen, &event))
        .setup(move |tauri_app| {
            dropped.mark("setup");
            let dir = tauri_app.path().app_cache_dir().ok().map(|d| d.join("pages"));
            let _ = dropped.cache.set(dir.clone());
            let _ = cache_tx.send(dir);
            let menu = file_menu(tauri_app.handle(), &dropped)?;
            let url = BASE.parse().expect("base address");
            let window = WebviewWindowBuilder::new(tauri_app, "main", WebviewUrl::CustomProtocol(url))
                .menu(menu)
                .title("Repo Atlas")
                .inner_size(1440.0, 900.0)
                .min_inner_size(420.0, 520.0)
                .build()?;
            dropped.mark("window");
            let handle = tauri_app.handle().clone();
            let app = dropped.clone();
            window.on_window_event(move |e| {
                if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = e
                    && let Some(p) = paths.first()
                {
                    open_path(handle.clone(), app.clone(), p.clone());
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Repo Atlas 창을 열지 못함")
        .run(move |_, event| {
            if let tauri::RunEvent::Exit = event {
                // a page half written would be made again next time; finish it
                for job in std::mem::take(&mut *ending.writing.lock().expect("writing")) {
                    let _ = job.join();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::{cache, recent};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    fn scratch(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("repo-atlas-desktop-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("dir");
        d
    }

    /// A page file of `len` bytes last used `age` seconds ago.
    fn page(dir: &Path, name: &str, len: usize, age: u64) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, vec![b'x'; len]).expect("write");
        let f = std::fs::File::options().write(true).open(&p).expect("open");
        f.set_modified(SystemTime::now() - Duration::from_secs(age))
            .expect("time");
        p
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .expect("dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn prune_keeps_the_newest_within_the_limits() {
        let d = scratch("prune");
        for i in 0..20 {
            page(&d, &format!("{i:02}.page"), 100, 100 - i);
        }
        // the page just written is the oldest by its time, and stays
        let keep = page(&d, "keep.page", 100, 1000);
        page(&d, "other.txt", 10, 5000);
        page(&d, "half.page.tmp7", 10, 200_000);
        page(&d, "fresh.page.tmp8", 10, 10);
        assert_eq!(cache::prune(&d, &keep, 16, u64::MAX), 5);
        let mut want: Vec<String> = (5..20).map(|i| format!("{i:02}.page")).collect();
        want.extend(["fresh.page.tmp8", "keep.page", "other.txt"].map(String::from));
        want.sort();
        assert_eq!(names(&d), want);
        // bytes: the keep page and the four newest fit in 500
        assert_eq!(cache::prune(&d, &keep, 16, 500), 11);
        assert_eq!(names(&d).iter().filter(|n| n.ends_with(".page")).count(), 5);
        assert!(d.join("19.page").exists() && d.join("16.page").exists());
        // one page over the limit by itself: kept when it is the one just written
        let big = page(&d, "big.page", 5000, 0);
        cache::prune(&d, &big, 16, 500);
        assert_eq!(names(&d).iter().filter(|n| n.ends_with(".page")).count(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn entry_with_another_key_is_removed() {
        let d = scratch("entry");
        let data = d.join("atlas-data.json");
        std::fs::write(&data, "{}").expect("write");
        let e = cache::entry(&d, &data).expect("entry");
        assert_eq!(e.read(), None);
        e.write(b"page").expect("write");
        assert_eq!(e.read().as_deref(), Some(&b"page"[..]));
        // the file changes: the old page goes when it opens again
        std::fs::write(&data, "{ }").expect("write");
        let e2 = cache::entry(&d, &data).expect("entry");
        assert_eq!(e2.file(), e.file());
        assert_eq!(e2.read(), None);
        assert!(!e.file().exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recent_files_newest_first_at_most_eight() {
        let d = scratch("recent");
        let files: Vec<PathBuf> = (0..10)
            .map(|i| {
                let p = d.join(format!("f{i}.json"));
                std::fs::write(&p, "{}").expect("write");
                p
            })
            .collect();
        let mut list = Vec::new();
        for p in &files {
            recent::add(&mut list, p);
        }
        // a path given another way is the same file
        recent::add(&mut list, &d.join(".").join("f5.json"));
        let canon = |i: usize| std::fs::canonicalize(&files[i]).expect("canon");
        let want: Vec<PathBuf> = [5, 9, 8, 7, 6, 4, 3, 2].map(canon).to_vec();
        assert_eq!(list, want);
        let kept = d.join("config").join("recent.json");
        recent::write(&kept, &list).expect("write");
        assert_eq!(recent::read(&kept), want);
        std::fs::write(&kept, "not json").expect("write");
        assert_eq!(recent::read(&kept), Vec::<PathBuf>::new());
        assert_eq!(recent::read(&d.join("missing.json")), Vec::<PathBuf>::new());
        let _ = std::fs::remove_dir_all(&d);
    }
}
