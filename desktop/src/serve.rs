use super::{App, Probe, load, page_for};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::http::{Request, Response, StatusCode, header};
use tauri::{AppHandle, Manager};

const OPEN_PAGE: &str = include_str!("open.html");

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

pub(super) fn serve(
    handle: &AppHandle,
    app: &App,
    req: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path();
    let query = req.uri().query().unwrap_or("");
    match (req.method().as_str(), path, app.probe.as_ref()) {
        ("GET", "/", _) if query == "open" => open_page(app),
        ("GET", "/", _) => current_page(handle, app),
        ("POST", "/open", _) => open_file(app, req),
        ("POST", "/open-path", _) => open_path(app, req.body()),
        ("GET", "/__mark", Some(_)) => {
            app.mark(&percent_decode(query));
            text(StatusCode::OK, "ok".into())
        }
        ("POST", "/__probe", Some(probe)) => finish_probe(handle, probe, req.body()),
        _ => text(StatusCode::NOT_FOUND, format!("{path}: 없음")),
    }
}

fn open_page(app: &App) -> Response<Cow<'static, [u8]>> {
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

fn current_page(handle: &AppHandle, app: &App) -> Response<Cow<'static, [u8]>> {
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

fn open_file(app: &App, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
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

fn open_path(app: &App, body: &[u8]) -> Response<Cow<'static, [u8]>> {
    // a path typed on the open page: opened as one given on the command line
    let path = PathBuf::from(String::from_utf8_lossy(body).trim());
    let dir = app.cache.get().cloned().flatten();
    if load(app, &path, dir.as_deref()) {
        text(StatusCode::OK, "ok".into())
    } else {
        let msg = app.shown.lock().expect("state").error.clone();
        text(StatusCode::UNPROCESSABLE_ENTITY, msg.unwrap_or_default())
    }
}

fn finish_probe(handle: &AppHandle, p: &Probe, body: &[u8]) -> Response<Cow<'static, [u8]>> {
    let result: serde_json::Value = serde_json::from_slice(body).unwrap_or(serde_json::Value::Null);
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
