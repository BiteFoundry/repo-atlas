pub fn status(site: Option<&str>) -> Result<(), String> {
    println!("status {}", site.unwrap_or("-"));
    Ok(())
}

pub fn view_item(key: &str) -> Result<(), String> {
    println!("item {key}");
    Ok(())
}

pub fn view_page(id: &str) -> Result<(), String> {
    println!("page {id}");
    Ok(())
}

pub fn put_item(key: &str) -> Result<(), String> {
    println!("put {key}");
    Ok(())
}

pub fn get_item(key: &str) -> Result<(), String> {
    println!("get {key}");
    Ok(())
}

pub fn push() -> Result<(), String> {
    Ok(())
}

pub fn pull() -> Result<(), String> {
    Ok(())
}

pub fn preview_file(path: &str) -> Result<(), String> {
    println!("preview {path}");
    Ok(())
}

pub fn move_item(from: &str, to: &str) -> Result<(), String> {
    println!("move {from} {to}");
    Ok(())
}

pub fn log_work(key: &str) -> Result<(), String> {
    println!("log {key}");
    Ok(())
}

pub fn daemon_start() -> Result<(), String> {
    Ok(())
}

pub fn daemon_run() -> Result<(), String> {
    Ok(())
}

pub fn resolve_site() -> &'static str {
    "default"
}

/// Runs the interactive mode. Extra details follow.
pub fn interactive_mode(site: &str) -> Result<(), String> {
    println!("interactive {site}");
    Ok(())
}
