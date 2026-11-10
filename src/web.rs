//! Веб-сервер (замена Apache): статические файлы, PHP через CGI, алиасы
//! (/phpmyadmin), список папок, перенаправление «красивых ссылок» на index.php.

use crate::cgi::{self, CgiBody, CgiCtx, CgiRequest};
use crate::util::{self, Logger};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MAX_BODY: u64 = 2 * 1024 * 1024 * 1024;

pub struct WebCtx {
    pub docroot: PathBuf,
    /// (имя в URL без слэшей, папка) — как `Alias` в Apache.
    pub aliases: Vec<(String, PathBuf)>,
    pub index: Vec<String>,
    pub listing: bool,
    pub front: bool,
    pub cgi: Option<CgiCtx>,
    pub tmp_dir: PathBuf,
    pub port: u16,
    pub log: Arc<Logger>,
    pub access: Mutex<Option<File>>,
}

pub struct WebServer {
    server: Arc<Server>,
    threads: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl WebServer {
    pub fn start(ctx: Arc<WebCtx>, listener: TcpListener, workers: usize) -> Result<WebServer, String> {
        let server = Arc::new(Server::from_listener(listener, None).map_err(|e| e.to_string())?);
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for i in 0..workers.max(1) {
            let (server, ctx, stop) = (server.clone(), ctx.clone(), stop.clone());
            let t = thread::Builder::new()
                .name(format!("web-{i}"))
                .spawn(move || worker(server, ctx, stop))
                .map_err(|e| e.to_string())?;
            threads.push(t);
        }
        Ok(WebServer { server, threads, stop })
    }

    /// Останавливает сервер. Ждёт завершения текущих запросов не дольше 3 секунд.
    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for _ in 0..self.threads.len() {
            self.server.unblock();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        for t in self.threads {
            while !t.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

fn worker(server: Arc<Server>, ctx: Arc<WebCtx>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match server.recv() {
            Ok(req) => handle(&ctx, req),
            Err(_) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

// ───────────────────────────── ответы ─────────────────────────────

/// Временный файл с телом запроса; удаляется после ответа.
struct Spool(Option<PathBuf>);
impl Drop for Spool {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

enum Reply {
    Bytes {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    File {
        headers: Vec<(String, String)>,
        file: File,
        len: usize,
    },
    // `body` объявлен раньше `_spool`, поэтому процесс PHP завершается до удаления файла.
    Stream {
        status: u16,
        headers: Vec<(String, String)>,
        body: CgiBody,
        _spool: Spool,
    },
}

impl Reply {
    fn status(&self) -> u16 {
        match self {
            Reply::Bytes { status, .. } | Reply::Stream { status, .. } => *status,
            Reply::File { .. } => 200,
        }
    }
}

fn ascii_value(v: &str) -> String {
    if v.is_ascii() {
        return v.to_string();
    }
    v.bytes()
        .map(|b| {
            if b.is_ascii() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn to_headers(h: &[(String, String)]) -> Vec<Header> {
    h.iter()
        .filter_map(|(k, v)| Header::from_bytes(k.as_bytes(), ascii_value(v).as_bytes()).ok())
        .collect()
}

fn send(req: Request, reply: Reply) -> io::Result<()> {
    match reply {
        Reply::Bytes { status, headers, body } => {
            let len = body.len();
            let r = Response::new(
                StatusCode(status),
                to_headers(&headers),
                io::Cursor::new(body),
                Some(len),
                None,
            )
            .with_chunked_threshold(usize::MAX);
            req.respond(r)
        }
        Reply::File { headers, file, len } => {
            let r = Response::new(StatusCode(200), to_headers(&headers), file, Some(len), None)
                .with_chunked_threshold(usize::MAX);
            req.respond(r)
        }
        Reply::Stream {
            status,
            headers,
            body,
            _spool,
        } => {
            let r = Response::new(StatusCode(status), to_headers(&headers), body, None, None)
                .with_chunked_threshold(usize::MAX);
            req.respond(r)
        }
    }
}

fn error_page(status: u16, msg: &str) -> Reply {
    let title = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{status} {title}</title>\
         <style>body{{font:16px system-ui,sans-serif;margin:12vh auto;max-width:680px;padding:0 20px;color:#222}}\
         h1{{font-size:28px}}</style></head><body><h1>{status} {title}</h1><p>{}</p><hr><small>nexora</small></body></html>",
        util::html_escape(msg)
    );
    Reply::Bytes {
        status,
        headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
        body: body.into_bytes(),
    }
}

fn redirect(location: String) -> Reply {
    Reply::Bytes {
        status: 301,
        headers: vec![
            ("Location".into(), location),
            ("Content-Type".into(), "text/plain".into()),
        ],
        body: Vec::new(),
    }
}

// ───────────────────────────── обработка запроса ─────────────────────────────

fn handle(ctx: &WebCtx, mut req: Request) {
    let method = req.method().as_str().to_string();
    let url = req.url().to_string();
    let remote = req.remote_addr().copied();
    let reply = route(ctx, &mut req);
    let status = reply.status();
    if let Err(e) = send(req, reply) {
        // клиент закрыл соединение — это нормально (например, браузер отменил загрузку)
        if e.kind() != io::ErrorKind::BrokenPipe && e.kind() != io::ErrorKind::ConnectionReset {
            ctx.log.log(&format!("web: ошибка отправки {url}: {e}"));
        }
    }
    let ip = remote.map(|a| a.ip().to_string()).unwrap_or_else(|| "-".into());
    if let Ok(mut g) = ctx.access.lock() {
        if let Some(f) = g.as_mut() {
            let _ = writeln!(f, "{ip} [{}] \"{method} {url}\" {status}", util::timestamp());
        }
    }
}

/// Короткие имена Windows (`HTACCE~1`, `GIT~1`) позволили бы обойти запрет на скрытые файлы.
fn looks_like_short_name(seg: &str) -> bool {
    seg.as_bytes().windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

fn header_value(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.to_string())
}

fn drain_body(req: &mut Request) {
    let _ = io::copy(&mut req.as_reader().take(16 * 1024 * 1024), &mut io::sink());
}

pub fn is_php(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "php" | "phtml" | "php3" | "php4" | "php5" | "php7" | "php8"
    )
}

/// `.htaccess` с «Require all denied» / «Deny from all» закрывает каталог (как в Apache).
fn ht_denies(dir: &Path) -> bool {
    let Ok(f) = File::open(dir.join(".htaccess")) else {
        return false;
    };
    let mut buf = Vec::new();
    let _ = f.take(32 * 1024).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .any(|l| l == "require all denied" || l == "deny from all")
}

fn ht_has_rewrite(dir: &Path) -> bool {
    let Ok(f) = File::open(dir.join(".htaccess")) else {
        return false;
    };
    let mut buf = Vec::new();
    let _ = f.take(64 * 1024).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf)
        .lines()
        .any(|l| l.trim().to_ascii_lowercase().starts_with("rewriterule"))
}

fn denied(base: &Path, dirs: &[&str]) -> bool {
    let mut p = base.to_path_buf();
    if ht_denies(&p) {
        return true;
    }
    for d in dirs {
        p.push(d);
        if ht_denies(&p) {
            return true;
        }
    }
    false
}

/// Ищет ближайший каталог с `.htaccess` (RewriteRule) и `index.php` — как WordPress.
fn front_controller(ctx: &WebCtx, base: &Path, prefix: &str, dirs: &[&str]) -> Option<(PathBuf, String)> {
    if !ctx.front {
        return None;
    }
    let mut k = dirs.len();
    loop {
        let mut dir = base.to_path_buf();
        for d in &dirs[..k] {
            dir.push(d);
        }
        let idx = dir.join("index.php");
        if idx.is_file() && ht_has_rewrite(&dir) {
            let name = if k == 0 {
                format!("{prefix}/index.php")
            } else {
                format!("{prefix}/{}/index.php", dirs[..k].join("/"))
            };
            return Some((idx, name));
        }
        if k == 0 {
            return None;
        }
        k -= 1;
    }
}

fn route(ctx: &WebCtx, req: &mut Request) -> Reply {
    let url = req.url().to_string();
    let (raw_path, query) = url.split_once('?').unwrap_or((url.as_str(), ""));
    let Some(decoded) = util::percent_decode(raw_path) else {
        return error_page(400, "Некорректный адрес.");
    };
    if !decoded.starts_with('/') {
        return error_page(400, "Некорректный адрес.");
    }
    let trailing = decoded.ends_with('/');

    let mut segs: Vec<&str> = Vec::new();
    for s in decoded.split('/') {
        if s.is_empty() || s == "." {
            continue;
        }
        // `..`, обратный слэш, `:` (потоки NTFS), хвостовые точки/пробелы (Windows) — запрещены
        if s == ".." || s.contains(['\\', ':']) || s.ends_with(['.', ' ']) || s.chars().any(|c| c.is_control()) {
            return error_page(400, "Некорректный адрес.");
        }
        if cfg!(windows) && looks_like_short_name(s) {
            return error_page(403, "Короткие имена файлов Windows (вида NAME~1) запрещены.");
        }
        if s.starts_with('.') && s != ".well-known" {
            return error_page(403, "Доступ к скрытым файлам запрещён.");
        }
        segs.push(s);
    }

    // алиас (/phpmyadmin) или корень сайтов
    let mut base: &Path = &ctx.docroot;
    let mut prefix = String::new();
    let mut rel: &[&str] = &segs;
    if let Some(first) = segs.first() {
        if let Some((_, dir)) = ctx.aliases.iter().find(|(n, _)| n.eq_ignore_ascii_case(first)) {
            base = dir;
            prefix = format!("/{first}");
            rel = &segs[1..];
        }
    }

    // идём по каталогам, пока не найдём файл
    let mut cur = base.to_path_buf();
    let mut dirs_ok = 0usize;
    let mut file_hit: Option<(PathBuf, usize)> = None;
    let mut missing = false;
    for (i, s) in rel.iter().enumerate() {
        let next = cur.join(s);
        match fs::metadata(&next) {
            Ok(m) if m.is_dir() => {
                cur = next;
                dirs_ok = i + 1;
            }
            Ok(m) if m.is_file() => {
                file_hit = Some((next, i + 1));
                break;
            }
            _ => {
                missing = true;
                break;
            }
        }
    }

    if denied(base, &rel[..dirs_ok]) {
        return error_page(403, "Доступ запрещён (.htaccess).");
    }

    if missing {
        if let Some((script, name)) = front_controller(ctx, base, &prefix, &rel[..dirs_ok]) {
            return run_php(ctx, req, &script, &name, "", query, &url, &ctx.docroot);
        }
        return error_page(404, &format!("Страница {decoded} не найдена."));
    }

    if let Some((file, used)) = file_hit {
        let extra = &rel[used..];
        if is_php(&file) {
            let script_name = format!("{prefix}/{}", rel[..used].join("/"));
            let path_info = if extra.is_empty() {
                String::new()
            } else {
                format!("/{}", extra.join("/"))
            };
            return run_php(ctx, req, &file, &script_name, &path_info, query, &url, &ctx.docroot);
        }
        if !extra.is_empty() {
            return error_page(404, &format!("Страница {decoded} не найдена."));
        }
        return serve_static(req, &file);
    }

    // каталог
    if !trailing {
        let mut loc = format!("{}/", util::url_encode_path(&decoded));
        if !query.is_empty() {
            loc.push('?');
            loc.push_str(query);
        }
        return redirect(loc);
    }
    let dir_url = if rel.is_empty() {
        format!("{prefix}/")
    } else {
        format!("{prefix}/{}/", rel.join("/"))
    };
    for name in &ctx.index {
        let f = cur.join(name);
        if f.is_file() {
            if is_php(&f) {
                return run_php(ctx, req, &f, &format!("{dir_url}{name}"), "", query, &url, &ctx.docroot);
            }
            return serve_static(req, &f);
        }
    }
    if let Some((script, name)) = front_controller(ctx, base, &prefix, &rel[..dirs_ok]) {
        return run_php(ctx, req, &script, &name, "", query, &url, &ctx.docroot);
    }
    if ctx.listing {
        return dir_listing(&cur, &decoded);
    }
    error_page(403, "Просмотр содержимого папки запрещён.")
}

fn serve_static(req: &mut Request, file: &Path) -> Reply {
    if !matches!(req.method(), Method::Get | Method::Head) {
        drain_body(req);
        let mut r = error_page(405, "Для этого файла разрешены только GET и HEAD.");
        if let Reply::Bytes { headers, status, .. } = &mut r {
            *status = 405;
            headers.push(("Allow".into(), "GET, HEAD".into()));
        }
        return r;
    }
    let Ok(meta) = fs::metadata(file) else {
        return error_page(404, "Файл не найден.");
    };
    let modified = meta.modified().ok().map(util::http_date);
    if let (Some(lm), Some(ims)) = (&modified, header_value(req, "if-modified-since")) {
        if ims.trim() == lm {
            return Reply::Bytes {
                status: 304,
                headers: vec![("Last-Modified".into(), lm.clone())],
                body: Vec::new(),
            };
        }
    }
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let Ok(f) = File::open(file) else {
        return error_page(403, "Нет доступа к файлу.");
    };
    let mut headers = vec![
        ("Content-Type".to_string(), util::mime_for(&ext).to_string()),
        ("Cache-Control".to_string(), "no-cache".to_string()),
    ];
    if let Some(lm) = modified {
        headers.push(("Last-Modified".into(), lm));
    }
    Reply::File {
        headers,
        file: f,
        len: meta.len() as usize,
    }
}

fn dir_listing(dir: &Path, url_path: &str) -> Reply {
    let mut entries: Vec<(String, bool, u64, SystemTime)> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if let Ok(m) = e.metadata() {
                entries.push((
                    name,
                    m.is_dir(),
                    m.len(),
                    m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ));
            }
        }
    }
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    let mut rows = String::new();
    if url_path != "/" {
        rows.push_str("<tr><td><a href=\"../\">⬆ ..</a></td><td></td><td></td></tr>");
    }
    for (name, is_dir, size, mtime) in entries {
        let (y, m, d, hh, mm, _, _) = util::civil(
            mtime
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        );
        let href = util::url_encode_path(&name) + if is_dir { "/" } else { "" };
        let shown = util::html_escape(&name) + if is_dir { "/" } else { "" };
        let size = if is_dir { String::new() } else { format_size(size) };
        rows.push_str(&format!(
            "<tr><td><a href=\"{href}\">{}{shown}</a></td><td class=\"r\">{size}</td><td>{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}</td></tr>",
            if is_dir { "📁 " } else { "📄 " }
        ));
    }
    let title = util::html_escape(url_path);
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Index of {title}</title>\
         <style>body{{font:15px system-ui,sans-serif;margin:30px auto;max-width:820px;padding:0 16px;color:#222}}\
         td{{padding:4px 18px 4px 0}}.r{{text-align:right}}a{{color:#0b5fff;text-decoration:none}}a:hover{{text-decoration:underline}}</style></head>\
         <body><h2>Index of {title}</h2><table>{rows}</table></body></html>"
    );
    Reply::Bytes {
        status: 200,
        headers: vec![
            ("Content-Type".into(), "text/html; charset=utf-8".into()),
            ("Cache-Control".into(), "no-cache".into()),
        ],
        body: body.into_bytes(),
    }
}

fn format_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1048576.0)
    } else {
        format!("{:.2} GB", n as f64 / 1073741824.0)
    }
}

/// Сохраняет тело запроса во временный файл (так php-cgi читает его без взаимных блокировок).
fn spool_body(ctx: &WebCtx, req: &mut Request) -> Result<(Spool, u64), Reply> {
    if req.body_length() == Some(0) {
        return Ok((Spool(None), 0));
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let path = ctx.tmp_dir.join(format!(
        "body_{}_{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = File::create(&path).map_err(|e| error_page(500, &format!("не удалось создать временный файл: {e}")))?;
    let guard = Spool(Some(path));
    let n = io::copy(&mut req.as_reader().take(MAX_BODY + 1), &mut f)
        .map_err(|e| error_page(400, &format!("не удалось прочитать запрос: {e}")))?;
    if n > MAX_BODY {
        return Err(error_page(413, "Слишком большой запрос."));
    }
    Ok((guard, n))
}

#[allow(clippy::too_many_arguments)]
fn run_php(
    ctx: &WebCtx,
    req: &mut Request,
    file: &Path,
    script_name: &str,
    path_info: &str,
    query: &str,
    request_uri: &str,
    docroot: &Path,
) -> Reply {
    let Some(cgi_ctx) = &ctx.cgi else {
        drain_body(req);
        return error_page(
            503,
            "PHP не установлен. Откройте панель управления и нажмите «Установить компоненты» (или выполните: nexora install).",
        );
    };
    let (spool, body_len) = match spool_body(ctx, req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .map(|h| (h.field.to_string(), h.value.to_string()))
        .collect();
    let host = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("localhost");
    let server_name = match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    let creq = CgiRequest {
        script_file: file,
        script_name,
        path_info,
        method: req.method().as_str(),
        query,
        request_uri,
        headers: &headers,
        remote: req.remote_addr().copied(),
        body_file: spool.0.as_deref(),
        body_len,
        docroot,
        server_name,
        server_port: ctx.port,
    };
    match cgi::run(cgi_ctx, &creq) {
        Ok(resp) => {
            for line in resp.junk.iter().take(5) {
                ctx.log.log(&format!("php-cgi: {line}"));
            }
            let mut headers = resp.headers;
            if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
                headers.push(("Content-Type".into(), "text/html; charset=UTF-8".into()));
            }
            Reply::Stream {
                status: resp.status,
                headers,
                body: resp.body,
                _spool: spool,
            }
        }
        Err(msg) => {
            ctx.log.log(&format!("php-cgi: {msg}"));
            error_page(502, &msg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;
    use std::sync::Barrier;

    #[test]
    fn short_names_are_recognized() {
        assert!(looks_like_short_name("HTACCE~1"));
        assert!(looks_like_short_name("GIT~1"));
        assert!(looks_like_short_name("a~2.php"));
        assert!(!looks_like_short_name("tilde~"));
        assert!(!looks_like_short_name("~backup"));
        assert!(!looks_like_short_name("index.php"));
    }

    /// Проверка целиком (сам дефект ловит тест `burst_of_blocking_tasks_all_start` в vendor/tiny_http):
    /// у tiny_http 0.12.0 пул потоков соединений имел гонку — если браузер открывал сразу несколько
    /// keep-alive соединений (Chrome — до 6 на хост), часть из них оставалась без потока, и страница
    /// «зависала». Здесь 24 клиента подключаются одновременно и держат соединения открытыми —
    /// ответить должны все.
    #[test]
    fn simultaneous_keepalive_connections_are_all_served() {
        const N: usize = 24;
        for round in 0..10 {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = Arc::new(Server::from_listener(listener, None).unwrap());
            let stop = Arc::new(AtomicBool::new(false));
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    let (s, stop) = (server.clone(), stop.clone());
                    thread::spawn(move || {
                        while !stop.load(Ordering::SeqCst) {
                            match s.recv_timeout(Duration::from_millis(50)) {
                                Ok(Some(rq)) => {
                                    let _ = rq.respond(Response::from_string("ok"));
                                }
                                Ok(None) => {}
                                Err(_) => break,
                            }
                        }
                    })
                })
                .collect();

            // даём 4 стартовым потокам пула дойти до ожидания — так и бывает у живого сервера
            thread::sleep(Duration::from_millis(100));
            let start = Arc::new(Barrier::new(N));
            let finish = Arc::new(Barrier::new(N + 1));
            let results = Arc::new(Mutex::new(Vec::new()));
            let clients: Vec<_> = (0..N)
                .map(|_| {
                    let (start, finish, results) = (start.clone(), finish.clone(), results.clone());
                    thread::spawn(move || {
                        start.wait();
                        let ok = (|| -> io::Result<bool> {
                            let mut s = TcpStream::connect(("127.0.0.1", port))?;
                            s.set_read_timeout(Some(Duration::from_secs(3)))?;
                            s.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n")?;
                            let mut got = Vec::new();
                            let mut buf = [0u8; 512];
                            while !got.ends_with(b"ok") {
                                let n = s.read(&mut buf)?;
                                if n == 0 {
                                    return Ok(false);
                                }
                                got.extend_from_slice(&buf[..n]);
                            }
                            Ok(true)
                        })()
                        .unwrap_or(false);
                        results.lock().unwrap().push(ok);
                        // соединение остаётся открытым, пока не ответят все — как у браузера
                        finish.wait();
                    })
                })
                .collect();
            finish.wait();
            let answered = results.lock().unwrap().iter().filter(|b| **b).count();
            for c in clients {
                let _ = c.join();
            }
            stop.store(true, Ordering::SeqCst);
            for w in workers {
                let _ = w.join();
            }
            assert_eq!(
                answered, N,
                "раунд {round}: ответили только {answered} из {N} соединений"
            );
        }
    }
}
