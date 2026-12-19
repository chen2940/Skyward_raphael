//! Lightweight HTTP/1.1 wireless file transfer server over WLAN.
//!
//! Serves internal storage (`/sdcard`) on the local network with strict root
//! containment and streaming disk I/O so multi-gigabyte ROM archives never
//! buffer in RAM.

use anyhow::{Context, Result, anyhow, bail, ensure};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tempfile::NamedTempFile;

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub const DEFAULT_PORT: u16 = 8080;
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub const PORT_END: u16 = 8090;

const MAX_CLIENTS: usize = 8;
const MAX_HEADER_LINE: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_SMALL_BODY: usize = 64 * 1024;
const STREAM_CHUNK: usize = 64 * 1024;
const ACCEPT_POLL_MS: u64 = 25;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct Server {
    port: u16,
    shutdown: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn start(root: PathBuf) -> Result<Self> {
        Self::start_on(root, "0.0.0.0", DEFAULT_PORT..=PORT_END)
    }

    pub fn start_on(root: PathBuf, bind: &str, ports: RangeInclusive<u16>) -> Result<Self> {
        let canonical_root = fs::canonicalize(&root)
            .with_context(|| format!("resolve transfer root {}", root.display()))?;
        ensure!(canonical_root.is_dir(), "transfer root is not a directory");

        let mut bound = None;
        let mut last_err = None;
        for port in ports {
            match TcpListener::bind((bind, port)) {
                Ok(listener) => {
                    let actual = listener.local_addr()?.port();
                    bound = Some((listener, actual));
                    break;
                }
                Err(error) => last_err = Some(error),
            }
        }
        let (listener, port) = bound.ok_or_else(|| {
            last_err
                .map(|e| anyhow!("bind wireless transfer port: {e}"))
                .unwrap_or_else(|| anyhow!("no available port for wireless transfer"))
        })?;
        listener.set_nonblocking(true).context("configure transfer listener")?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));
        let active = Arc::new(AtomicUsize::new(0));
        let root_arc = Arc::new(canonical_root);

        let flag = shutdown.clone();
        let alive = running.clone();
        let thread = thread::Builder::new()
            .name("wifi-transfer".into())
            .spawn(move || {
                accept_loop(listener, root_arc, flag, active);
                alive.store(false, Ordering::Release);
            })
            .context("spawn wireless transfer thread")?;

        Ok(Self { port, shutdown, running, thread: Some(thread) })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn accept_loop(
    listener: TcpListener,
    root: Arc<PathBuf>,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
) {
    while !shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if active.fetch_add(1, Ordering::AcqRel) >= MAX_CLIENTS {
                    active.fetch_sub(1, Ordering::AcqRel);
                    let mut stream = stream;
                    let _ = stream.set_nonblocking(false);
                    let _ = send_text(&mut stream, "503 Service Unavailable", "Server busy; try again shortly.");
                    continue;
                }
                let guard = ActiveGuard(active.clone());
                let root = root.clone();
                let flag = shutdown.clone();
                if thread::Builder::new()
                    .name("wifi-xfer-conn".into())
                    .spawn(move || {
                        let _guard = guard;
                        let _ = handle_connection(stream, &root, &flag);
                    })
                    .is_err()
                {
                    // Guard dropped automatically.
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(ACCEPT_POLL_MS));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

struct RequestHead {
    method: String,
    route: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
}

fn handle_connection(stream: TcpStream, root: &Path, shutdown: &AtomicBool) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::with_capacity(STREAM_CHUNK, stream);

    let Some(req) = read_request_head(&mut reader)? else {
        return Ok(());
    };

    let result = match (req.method.as_str(), req.route.as_str()) {
        ("GET", "/") | ("GET", "/browse") => {
            let rel = req.query.get("path").map(String::as_str).unwrap_or("");
            serve_browse(&mut writer, root, rel)
        }
        ("GET", "/download") => {
            let rel = req.query.get("path").map(String::as_str).unwrap_or("");
            serve_download(&mut writer, root, rel, shutdown)
        }
        ("POST", "/upload") => {
            let rel = req.query.get("path").map(String::as_str).unwrap_or("");
            handle_upload_multipart(&mut reader, &mut writer, root, rel, &req.headers, shutdown)
        }
        ("PUT", "/upload") => {
            let rel = req.query.get("path").map(String::as_str).unwrap_or("");
            let name = req.query.get("name").map(String::as_str).unwrap_or("");
            handle_upload_raw(&mut reader, &mut writer, root, rel, name, &req.headers, shutdown)
        }
        ("POST", "/mkdir") => {
            let rel = req.query.get("path").map(String::as_str).unwrap_or("");
            handle_mkdir(&mut reader, &mut writer, root, rel, &req.query, &req.headers)
        }
        ("POST", "/delete") => {
            let rel = req.query.get("path").map(String::as_str).unwrap_or("");
            handle_delete(&mut reader, &mut writer, root, rel, &req.headers)
        }
        _ => send_text(&mut writer, "404 Not Found", "Not found"),
    };
    if let Err(error) = result {
        let _ = send_text(&mut writer, "400 Bad Request", &format!("Error: {error:#}"));
    }
    Ok(())
}

fn read_request_head(reader: &mut BufReader<TcpStream>) -> Result<Option<RequestHead>> {
    let Some(first) = read_line_limited(reader, MAX_HEADER_LINE)? else {
        return Ok(None);
    };
    let line = first.trim_end_matches(['\r', '\n']);
    if line.is_empty() {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().context("missing HTTP method")?.to_ascii_uppercase();
    let target = parts.next().context("missing HTTP target")?;
    let (raw_route, raw_query) = match target.split_once('?') {
        Some((route, query)) => (route, query),
        None => (target, ""),
    };
    let route = percent_decode(raw_route)?;
    let query = parse_query(raw_query);
    let mut headers = HashMap::new();
    for _ in 0..MAX_HEADERS {
        let Some(hline) = read_line_limited(reader, MAX_HEADER_LINE)? else {
            break;
        };
        let trimmed = hline.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Ok(Some(RequestHead { method, route, query, headers }))
}

fn read_line_limited(reader: &mut impl BufRead, max: usize) -> Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            ensure!(buf.len() + pos + 1 <= max, "HTTP header line too long");
            buf.extend_from_slice(&available[..=pos]);
            reader.consume(pos + 1);
            break;
        }
        ensure!(buf.len() + available.len() <= max, "HTTP header line too long");
        let len = available.len();
        buf.extend_from_slice(available);
        reader.consume(len);
    }
    String::from_utf8(buf).context("non-UTF-8 HTTP header").map(Some)
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if raw.is_empty() {
        return map;
    }
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if let (Ok(k), Ok(v)) = (percent_decode_plus(k), percent_decode_plus(v)) {
            map.insert(k, v);
        }
    }
    map
}

fn percent_decode(input: &str) -> Result<String> {
    percent_decode_impl(input, false)
}

fn percent_decode_plus(input: &str) -> Result<String> {
    percent_decode_impl(input, true)
}

fn percent_decode_impl(input: &str, plus_is_space: bool) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_val(bytes[i + 1]).context("invalid percent encoding")?;
                let lo = hex_val(bytes[i + 2]).context("invalid percent encoding")?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'%' => bail!("truncated percent encoding"),
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).context("invalid UTF-8 in URL")
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_rel_path(rel: &str) -> Result<PathBuf> {
    ensure!(!rel.contains('\0') && !rel.contains('\\'), "invalid path characters");
    let trimmed = rel.trim_start_matches('/');
    let mut out = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("path traversal is not allowed");
            }
        }
    }
    Ok(out)
}

fn resolve_existing(root: &Path, rel: &str) -> Result<(PathBuf, String)> {
    let clean = sanitize_rel_path(rel)?;
    let candidate = if clean.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(&clean)
    };
    let canonical = fs::canonicalize(&candidate).context("path not found")?;
    ensure!(canonical.starts_with(root), "path escapes storage root");
    let normalized = clean
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Ok((canonical, normalized))
}

fn validate_entry_name(name: &str) -> Result<&str> {
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && name.len() <= 255
            && name != "."
            && name != ".."
            && !name.contains('/')
            && !name.contains('\\')
            && !name.contains('\0')
            && !name.chars().any(char::is_control),
        "invalid file or folder name"
    );
    Ok(name)
}

fn serve_browse(writer: &mut TcpStream, root: &Path, rel: &str) -> Result<()> {
    let (dir, norm) = resolve_existing(root, rel)?;
    ensure!(dir.is_dir(), "target is not a directory");

    struct Entry {
        name: String,
        is_dir: bool,
        size: u64,
    }
    let mut entries = Vec::new();
    for item in fs::read_dir(&dir).context("read directory")? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        let Ok(meta) = fs::symlink_metadata(item.path()) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        entries.push(Entry {
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_file() { meta.len() } else { 0 },
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let display_path = if norm.is_empty() { "/sdcard".to_string() } else { format!("/sdcard/{norm}") };
    let encoded_dir = percent_encode(&norm);
    let parent_link = if norm.is_empty() {
        None
    } else {
        let parent = norm.rsplit_once('/').map_or("", |(p, _)| p);
        Some(format!("/browse?path={}", percent_encode(parent)))
    };

    let mut html = String::with_capacity(4096);
    html.push_str("<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    html.push_str("<title>Skyward Wi-Fi Transfer</title><style>");
    html.push_str("*{box-sizing:border-box}body{font-family:system-ui,-apple-system,sans-serif;max-width:860px;margin:0 auto;padding:16px;background:#f5f6f8;color:#1d2129}");
    html.push_str("h1{font-size:20px;margin:0 0 8px}.path{color:#4e5969;font-size:14px;overflow-wrap:anywhere;margin-bottom:16px}");
    html.push_str(".card{background:#fff;border-radius:12px;padding:14px 16px;margin-bottom:14px;box-shadow:0 1px 3px rgba(0,0,0,.06)}");
    html.push_str(".bar{display:flex;gap:8px;align-items:center}.bar input{flex:1;min-width:0;max-width:100%;font:inherit}");
    html.push_str("input[type=text]{padding:8px 10px;border:1px solid #d9dce3;border-radius:8px}");
    html.push_str("button,.btn{background:#2f6bff;color:#fff;border:0;border-radius:8px;padding:8px 14px;cursor:pointer;text-decoration:none;font-size:14px}");
    html.push_str(".btn-del{background:#f53f3f;padding:5px 10px;font-size:12px}.btn-dl{background:#00b42a;padding:5px 10px;font-size:12px}");
    html.push_str("table{width:100%;border-collapse:collapse}th,td{padding:10px 6px;border-bottom:1px solid #eef0f4;text-align:left;font-size:14px}");
    html.push_str("th:last-child,td.ops{text-align:right}td.size,td.ops{white-space:nowrap}.ops form{display:inline-block}a.name{color:#1d2129;text-decoration:none;font-weight:500;overflow-wrap:anywhere}");
    html.push_str(".prog{margin-top:8px;font-size:13px;color:#4e5969;overflow-wrap:anywhere}");
    html.push_str("@media(max-width:600px){body{padding:12px}.card{padding:12px;margin-bottom:12px}.bar{display:grid;grid-template-columns:minmax(0,1fr)}.bar input,.bar button{width:100%;min-height:44px}.bar input[type=file]{padding:8px 0}");
    html.push_str("table,tbody,tbody>tr,td{display:block}thead{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)}");
    html.push_str("tbody>tr{padding:8px 0;border-bottom:1px solid #eef0f4}tbody>tr:last-child{border-bottom:0}td{border:0;padding:4px 0}tr.entry{display:grid;grid-template-columns:minmax(0,1fr) auto;align-items:center;gap:0 8px}td.entry-name{grid-column:1/-1}");
    html.push_str("td.size{white-space:normal;overflow-wrap:anywhere}td.ops{white-space:normal}td.ops .btn{display:inline-flex;align-items:center;justify-content:center;min-height:44px;min-width:44px;font-size:14px}}");
    html.push_str("@media(prefers-color-scheme:dark){");
    html.push_str("body{background:#111317;color:#e5e7eb}.card{background:#1b1f26}.path,.prog{color:#9ca3af}");
    html.push_str("th,td,tbody>tr{border-color:#2a2f3a}a.name{color:#f3f4f6}input[type=text]{background:#111317;color:#f3f4f6;border-color:#374151}}");
    html.push_str("</style></head><body><h1>Skyward Wi-Fi 无线传输</h1><div class=\"path\">");
    html.push_str(&html_escape(&display_path));
    html.push_str("</div><div class=\"card\"><form id=\"upForm\" method=\"post\" enctype=\"multipart/form-data\" action=\"/upload?path=");
    html.push_str(&encoded_dir);
    html.push_str("\"><div class=\"bar\"><input id=\"files\" type=\"file\" name=\"file\" multiple required><button type=\"submit\">上传文件 / Upload</button></div><div id=\"prog\" class=\"prog\"></div></form></div>");
    html.push_str("<div class=\"card\"><form method=\"post\" action=\"/mkdir?path=");
    html.push_str(&encoded_dir);
    html.push_str("\"><div class=\"bar\"><input type=\"text\" name=\"name\" placeholder=\"新建文件夹名称 / New folder\" required><button type=\"submit\">新建文件夹</button></div></form></div>");
    html.push_str("<div class=\"card\"><table role=\"table\"><thead><tr><th scope=\"col\">名称 / Name</th><th scope=\"col\">大小 / Size</th><th scope=\"col\">操作</th></tr></thead><tbody>");

    if let Some(parent) = parent_link {
        html.push_str("<tr><td colspan=\"3\"><a class=\"name\" href=\"");
        html.push_str(&parent);
        html.push_str("\">⬅ 返回上级目录 (..)</a></td></tr>");
    }
    if entries.is_empty() {
        html.push_str("<tr><td colspan=\"3\" style=\"color:#86909c\">目录为空 / Empty directory</td></tr>");
    }
    for entry in entries {
        let child_rel = if norm.is_empty() { entry.name.clone() } else { format!("{norm}/{}", entry.name) };
        let encoded_child = percent_encode(&child_rel);
        let escaped_name = html_escape(&entry.name);
        html.push_str("<tr class=\"entry\"><td class=\"entry-name\">");
        if entry.is_dir {
            html.push_str("<a class=\"name\" href=\"/browse?path=");
            html.push_str(&encoded_child);
            html.push_str("\">📁 ");
            html.push_str(&escaped_name);
            html.push_str("</a></td><td class=\"size\">—</td><td class=\"ops\">");
        } else {
            html.push_str("<a class=\"name\" href=\"/download?path=");
            html.push_str(&encoded_child);
            html.push_str("\">📄 ");
            html.push_str(&escaped_name);
            html.push_str("</a></td><td class=\"size\">");
            html.push_str(&format_size(entry.size));
            html.push_str("</td><td class=\"ops\"><a class=\"btn btn-dl\" href=\"/download?path=");
            html.push_str(&encoded_child);
            html.push_str("\">下载</a> ");
        }
        html.push_str("<form method=\"post\" action=\"/delete?path=");
        html.push_str(&encoded_child);
        html.push_str("\" onsubmit=\"return confirm('确认删除？')\"><button class=\"btn btn-del\" type=\"submit\">删除</button></form></td></tr>");
    }
    html.push_str("</tbody></table></div><script>");
    html.push_str("const f=document.getElementById('upForm'),p=document.getElementById('prog');");
    html.push_str("f.addEventListener('submit',e=>{const i=document.getElementById('files');if(!i.files.length)return;e.preventDefault();");
    html.push_str("const fd=new FormData(f),x=new XMLHttpRequest();x.open('POST',f.action);");
    html.push_str("x.upload.onprogress=ev=>{if(ev.lengthComputable)p.textContent='上传中 '+Math.round(ev.loaded*100/ev.total)+'%';};");
    html.push_str("x.onload=()=>{if(x.status>=200&&x.status<400)location.reload();else p.textContent='上传失败: '+x.responseText;};");
    html.push_str("x.onerror=()=>{p.textContent='网络连接中断';};x.send(fd);});");
    html.push_str("</script></body></html>");

    send_response(writer, "200 OK", "text/html; charset=utf-8", html.as_bytes())
}

fn serve_download(writer: &mut TcpStream, root: &Path, rel: &str, shutdown: &AtomicBool) -> Result<()> {
    let (path, _) = resolve_existing(root, rel)?;
    let meta = fs::symlink_metadata(&path).context("stat file")?;
    ensure!(meta.is_file(), "target is not a regular file");
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("download.bin");
    let ascii_name: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') { c } else { '_' })
        .collect();
    let encoded_name = percent_encode(name);
    let mut file = File::open(&path).context("open file for download")?;
    let len = meta.len();
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nContent-Disposition: attachment; filename=\"{ascii_name}\"; filename*=UTF-8''{encoded_name}\r\nConnection: close\r\n\r\n"
    );
    writer.write_all(header.as_bytes())?;
    let mut buf = vec![0u8; STREAM_CHUNK];
    while !shutdown.load(Ordering::Acquire) {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
    }
    writer.flush()?;
    Ok(())
}

fn handle_upload_raw(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    root: &Path,
    rel: &str,
    name: &str,
    headers: &HashMap<String, String>,
    shutdown: &AtomicBool,
) -> Result<()> {
    let (dir, _) = resolve_existing(root, rel)?;
    ensure!(dir.is_dir(), "upload target is not a directory");
    let filename = validate_entry_name(name)?;
    let target = dir.join(filename);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        ensure!(!meta.file_type().is_symlink() && !meta.is_dir(), "cannot overwrite symlink or directory");
    }
    let content_len: u64 = headers
        .get("content-length")
        .context("missing Content-Length")?
        .parse()
        .context("invalid Content-Length")?;

    let mut temp = NamedTempFile::new_in(&dir).context("create temporary upload file")?;
    let mut remaining = content_len;
    let mut buf = vec![0u8; STREAM_CHUNK];
    while remaining > 0 {
        ensure!(!shutdown.load(Ordering::Acquire), "server shutting down");
        let want = (remaining as usize).min(buf.len());
        let n = reader.read(&mut buf[..want])?;
        ensure!(n > 0, "unexpected end of upload stream");
        temp.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    temp.as_file().sync_all()?;
    temp.persist(&target).context("save uploaded file")?;
    send_text(writer, "200 OK", "Uploaded")
}

fn handle_upload_multipart(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    root: &Path,
    rel: &str,
    headers: &HashMap<String, String>,
    shutdown: &AtomicBool,
) -> Result<()> {
    let (dir, norm) = resolve_existing(root, rel)?;
    ensure!(dir.is_dir(), "upload target is not a directory");
    let content_type = headers.get("content-type").context("missing Content-Type")?;
    let boundary = extract_boundary(content_type).context("missing multipart boundary")?;
    let content_len: u64 = headers
        .get("content-length")
        .context("missing Content-Length")?
        .parse()
        .context("invalid Content-Length")?;

    let mut body = reader.take(content_len);
    let mut stream = MultipartReader::new(&mut body, &boundary);
    let mut saved = 0usize;
    while let Some(part_headers) = stream.next_part()? {
        let Some(raw_name) = extract_filename(&part_headers) else {
            stream.discard_part(shutdown)?;
            continue;
        };
        let base = raw_name.rsplit(['/', '\\']).next().unwrap_or(&raw_name);
        if base.is_empty() {
            stream.discard_part(shutdown)?;
            continue;
        }
        let filename = validate_entry_name(base)?;
        let target = dir.join(filename);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            ensure!(!meta.file_type().is_symlink() && !meta.is_dir(), "cannot overwrite symlink or directory");
        }
        let mut temp = NamedTempFile::new_in(&dir).context("create temporary upload file")?;
        stream.copy_part_to(&mut temp, shutdown)?;
        temp.as_file().sync_all()?;
        temp.persist(&target).context("save uploaded file")?;
        saved += 1;
    }
    ensure!(saved > 0, "no file uploaded");
    send_redirect(writer, &format!("/browse?path={}", percent_encode(&norm)))
}

fn handle_mkdir(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    root: &Path,
    rel: &str,
    query: &HashMap<String, String>,
    headers: &HashMap<String, String>,
) -> Result<()> {
    let (dir, norm) = resolve_existing(root, rel)?;
    ensure!(dir.is_dir(), "target is not a directory");
    let body_params = read_form_body(reader, headers)?;
    let raw_name = body_params
        .get("name")
        .or_else(|| query.get("name"))
        .map(String::as_str)
        .context("missing folder name")?;
    let name = validate_entry_name(raw_name)?;
    let target = dir.join(name);
    fs::create_dir(&target).context("create folder")?;
    send_redirect(writer, &format!("/browse?path={}", percent_encode(&norm)))
}

fn handle_delete(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    root: &Path,
    rel: &str,
    headers: &HashMap<String, String>,
) -> Result<()> {
    let _ = read_form_body(reader, headers)?;
    let (target, norm) = resolve_existing(root, rel)?;
    ensure!(target != root, "cannot delete storage root");
    let meta = fs::symlink_metadata(&target).context("stat target")?;
    if meta.is_dir() {
        fs::remove_dir_all(&target).context("remove folder")?;
    } else {
        fs::remove_file(&target).context("remove file")?;
    }
    let parent = norm.rsplit_once('/').map_or("", |(p, _)| p);
    send_redirect(writer, &format!("/browse?path={}", percent_encode(parent)))
}

fn read_form_body(reader: &mut BufReader<TcpStream>, headers: &HashMap<String, String>) -> Result<HashMap<String, String>> {
    let len: usize = headers
        .get("content-length")
        .map(|v| v.parse().context("invalid Content-Length"))
        .transpose()?
        .unwrap_or(0);
    if len == 0 {
        return Ok(HashMap::new());
    }
    ensure!(len <= MAX_SMALL_BODY, "form body too large");
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    let text = String::from_utf8(buf).context("invalid UTF-8 body")?;
    Ok(parse_query(&text))
}

fn extract_boundary(content_type: &str) -> Option<String> {
    for part in content_type.split(';').skip(1) {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("boundary=").or_else(|| part.strip_prefix("BOUNDARY=")) {
            let trimmed = rest.trim().trim_matches('"');
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_filename(headers: &str) -> Option<String> {
    for line in headers.lines() {
        let lower = line.to_ascii_lowercase();
        if !lower.starts_with("content-disposition:") {
            continue;
        }
        for param in line.split(';').skip(1) {
            let param = param.trim();
            if let Some(rest) = param.strip_prefix("filename=") {
                return Some(rest.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

struct MultipartReader<'a, R: Read> {
    inner: &'a mut R,
    buf: Vec<u8>,
    eof: bool,
    started: bool,
    done: bool,
    first_delim: Vec<u8>,
    next_delim: Vec<u8>,
}

impl<'a, R: Read> MultipartReader<'a, R> {
    fn new(inner: &'a mut R, boundary: &str) -> Self {
        Self {
            inner,
            buf: Vec::with_capacity(STREAM_CHUNK * 2),
            eof: false,
            started: false,
            done: false,
            first_delim: format!("--{boundary}").into_bytes(),
            next_delim: format!("\r\n--{boundary}").into_bytes(),
        }
    }

    fn fill(&mut self) -> Result<usize> {
        if self.eof {
            return Ok(0);
        }
        let mut tmp = [0u8; STREAM_CHUNK];
        let n = self.inner.read(&mut tmp)?;
        if n == 0 {
            self.eof = true;
        } else {
            self.buf.extend_from_slice(&tmp[..n]);
        }
        Ok(n)
    }

    fn next_part(&mut self) -> Result<Option<String>> {
        if self.done {
            return Ok(None);
        }
        if !self.started {
            self.started = true;
            loop {
                if let Some(pos) = find_bytes(&self.buf, &self.first_delim) {
                    self.buf.drain(..pos + self.first_delim.len());
                    break;
                }
                ensure!(self.fill()? > 0, "multipart boundary not found");
                if self.buf.len() > MAX_SMALL_BODY {
                    bail!("multipart preamble too large");
                }
            }
        }
        while self.buf.len() < 2 && !self.eof {
            self.fill()?;
        }
        if self.buf.starts_with(b"--") {
            self.done = true;
            return Ok(None);
        }
        ensure!(self.buf.starts_with(b"\r\n"), "malformed multipart boundary line");
        self.buf.drain(..2);
        loop {
            if let Some(pos) = find_bytes(&self.buf, b"\r\n\r\n") {
                let header_bytes: Vec<u8> = self.buf.drain(..pos).collect();
                self.buf.drain(..4);
                let text = String::from_utf8(header_bytes).context("invalid multipart headers")?;
                return Ok(Some(text));
            }
            ensure!(self.buf.len() <= MAX_SMALL_BODY, "multipart part headers too large");
            ensure!(self.fill()? > 0, "truncated multipart part headers");
        }
    }

    fn copy_part_to(&mut self, out: &mut impl Write, shutdown: &AtomicBool) -> Result<()> {
        let needle_len = self.next_delim.len();
        loop {
            ensure!(!shutdown.load(Ordering::Acquire), "server shutting down");
            if let Some(pos) = find_bytes(&self.buf, &self.next_delim) {
                if pos > 0 {
                    out.write_all(&self.buf[..pos])?;
                }
                self.buf.drain(..pos + needle_len);
                return Ok(());
            }
            if self.buf.len() > needle_len {
                let flush = self.buf.len() - needle_len;
                out.write_all(&self.buf[..flush])?;
                self.buf.drain(..flush);
            }
            ensure!(self.fill()? > 0, "truncated multipart file body");
        }
    }

    fn discard_part(&mut self, shutdown: &AtomicBool) -> Result<()> {
        let mut sink = io::sink();
        self.copy_part_to(&mut sink, shutdown)
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn send_response(writer: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) -> Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    writer.write_all(head.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()?;
    Ok(())
}

fn send_text(writer: &mut TcpStream, status: &str, body: &str) -> Result<()> {
    send_response(writer, status, "text/plain; charset=utf-8", body.as_bytes())
}

fn send_redirect(writer: &mut TcpStream, location: &str) -> Result<()> {
    let head = format!(
        "HTTP/1.1 303 See Other\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    writer.write_all(head.as_bytes())?;
    writer.flush()?;
    Ok(())
}

fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;

    fn send_http(port: u16, raw: &[u8]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.write_all(raw).unwrap();
        stream.flush().unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).unwrap();
        String::from_utf8_lossy(&resp).into_owned()
    }

    #[test]
    fn browse_upload_download_mkdir_delete_and_reject_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::start_on(dir.path().to_path_buf(), "127.0.0.1", 0..=0).unwrap();
        let port = server.port();
        assert!(server.running());

        // 1. Create folder via POST /mkdir
        let body = "name=roms";
        let resp = send_http(
            port,
            format!(
                "POST /mkdir?path= HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        );
        assert!(resp.starts_with("HTTP/1.1 303"), "{resp}");
        assert!(dir.path().join("roms").is_dir());

        // 2. Multipart upload into subfolder
        let boundary = "----SkywardBoundary123";
        let payload = b"hello-wireless-transfer-payload";
        let mut mp = Vec::new();
        mp.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.zip\"\r\nContent-Type: application/zip\r\n\r\n").as_bytes());
        mp.extend_from_slice(payload);
        mp.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut req = format!(
            "POST /upload?path=roms HTTP/1.1\r\nHost: localhost\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\n\r\n",
            mp.len()
        )
        .into_bytes();
        req.extend_from_slice(&mp);
        let resp = send_http(port, &req);
        assert!(resp.starts_with("HTTP/1.1 303"), "{resp}");
        assert_eq!(fs::read(dir.path().join("roms/test.zip")).unwrap(), payload);

        // 3. Browse lists the uploaded file
        let resp = send_http(port, b"GET /browse?path=roms HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
        assert!(resp.contains("test.zip"));

        // 4. Download returns exact bytes
        let resp = send_http(port, b"GET /download?path=roms/test.zip HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
        assert!(resp.ends_with("hello-wireless-transfer-payload"));

        // 5. Traversal is rejected
        let resp = send_http(port, b"GET /download?path=../../etc/passwd HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 400"), "{resp}");
        let resp = send_http(port, b"POST /delete?path= HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 400"), "{resp}");

        // 6. Delete file
        let resp = send_http(port, b"POST /delete?path=roms/test.zip HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n");
        assert!(resp.starts_with("HTTP/1.1 303"), "{resp}");
        assert!(!dir.path().join("roms/test.zip").exists());

        server.stop();
    }
}
