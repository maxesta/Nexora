//! Мелкие утилиты: журнал, время (UTC), URL/HTML-кодирование, MIME, поиск программ.

use std::collections::VecDeque;
use std::collections::hash_map::RandomState;
use std::fs::{File, OpenOptions};
use std::hash::BuildHasher;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ───────────────────────────── время ─────────────────────────────

/// Unix-секунды -> (год, месяц, день, час, минута, секунда, день недели 0=вс).
pub fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let wd = (days + 4).rem_euclid(7) as u32;
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
        wd,
    )
}

fn unix_secs(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// "2026-11-05 20:57:01" (UTC).
pub fn timestamp() -> String {
    let (y, m, d, hh, mm, ss, _) = civil(unix_secs(SystemTime::now()));
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
}

/// "Thu, 05 Nov 2026 20:57:01 GMT" — формат HTTP-даты.
pub fn http_date(t: SystemTime) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (y, m, d, hh, mm, ss, wd) = civil(unix_secs(t));
    format!(
        "{}, {d:02} {} {y:04} {hh:02}:{mm:02}:{ss:02} GMT",
        DAYS[wd as usize],
        MONTHS[(m - 1) as usize]
    )
}

// ───────────────────────────── журнал ─────────────────────────────

/// Журнал: печатает в консоль, хранит последние строки в памяти и пишет в файл.
pub struct Logger {
    ring: Mutex<VecDeque<String>>,
    file: Mutex<Option<File>>,
}

impl Logger {
    pub fn new(path: Option<&Path>) -> Logger {
        let file = path.and_then(|p| OpenOptions::new().create(true).append(true).open(p).ok());
        Logger {
            ring: Mutex::new(VecDeque::new()),
            file: Mutex::new(file),
        }
    }

    pub fn log(&self, msg: &str) {
        let line = format!("[{}] {}", timestamp(), msg);
        let _ = writeln!(std::io::stdout(), "{line}");
        if let Ok(mut r) = self.ring.lock() {
            if r.len() >= 500 {
                r.pop_front();
            }
            r.push_back(line.clone());
        }
        if let Ok(mut f) = self.file.lock() {
            if let Some(f) = f.as_mut() {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    pub fn tail(&self, n: usize) -> Vec<String> {
        let r = self
            .ring
            .lock()
            .map(|r| r.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let skip = r.len().saturating_sub(n);
        r.into_iter().skip(skip).collect()
    }
}

/// Последние `n` строк текстового файла (читает не больше 64 КБ с конца).
pub fn tail_file(path: &Path, n: usize) -> Vec<String> {
    let Ok(mut f) = File::open(path) else { return Vec::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(64 * 1024);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    let _ = f.take(64 * 1024).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // первая строка может быть обрезана
    }
    let skip = lines.len().saturating_sub(n);
    lines.into_iter().skip(skip).collect()
}

// ───────────────────────────── URL / HTML ─────────────────────────────

/// Декодирует %XX. `None`, если последовательность неверна или результат не UTF-8.
pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Кодирует путь для URL: `/` остаётся, всё кроме `A-Za-z0-9-._~` -> %XX.
pub fn url_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        match c {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(c as char),
            _ => out.push_str(&format!("%{c:02X}")),
        }
    }
    out
}

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Content-Type по расширению (в нижнем регистре, без точки).
pub fn mime_for(ext: &str) -> &'static str {
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "txt" | "log" | "md" | "csv" | "sql" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

// ───────────────────────────── прочее ─────────────────────────────

/// Путь со слэшами `/` — безопасен для php.ini / my.ini на Windows.
pub fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Случайная строка из букв и цифр (источник случайности — RandomState, т.е. ОС).
pub fn random_string(len: usize) -> String {
    const A: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let rs = RandomState::new();
    (0..len)
        .map(|i| A[(rs.hash_one(i as u64 ^ 0x9E37_79B9) % A.len() as u64) as usize] as char)
        .collect()
}

/// Принимает ли локальный порт TCP-соединения.
pub fn port_open(host: &str, port: u16) -> bool {
    let ip = if host == "localhost" || host.is_empty() {
        "127.0.0.1"
    } else {
        host
    };
    match format!("{ip}:{port}").parse::<SocketAddr>() {
        Ok(addr) => TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok(),
        Err(_) => false,
    }
}

pub fn is_loopback(bind: &str) -> bool {
    matches!(bind, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Ищет первую существующую программу из `names` в каталоге `dir` (и `dir/bin`).
pub fn find_bin(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    for sub in ["", "bin"] {
        for n in names {
            let p = if sub.is_empty() {
                dir.join(exe_name(n))
            } else {
                dir.join(sub).join(exe_name(n))
            };
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Ищет программу в PATH и в обычных системных каталогах (`/usr/sbin` и т.п.).
pub fn which(names: &[&str]) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if !cfg!(windows) {
        for extra in [
            "/usr/sbin",
            "/usr/local/sbin",
            "/usr/libexec",
            "/usr/local/bin",
            "/opt/homebrew/bin",
            "/opt/homebrew/sbin",
        ] {
            dirs.push(PathBuf::from(extra));
        }
    }
    for d in dirs {
        for n in names {
            let p = d.join(exe_name(n));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0, 4));
        assert_eq!(
            http_date(UNIX_EPOCH + Duration::from_secs(1_793_995_200)),
            "Fri, 06 Nov 2026 20:00:00 GMT"
        );
        assert_eq!(civil(951_782_400).0, 2000); // 2000-02-29
        assert_eq!(civil(951_782_400).1, 2);
        assert_eq!(civil(951_782_400).2, 29);
    }

    #[test]
    fn percent() {
        assert_eq!(percent_decode("/a%20b/%D0%BF").as_deref(), Some("/a b/п"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%4"), None);
        assert_eq!(percent_decode("%FF"), None); // не UTF-8
        assert_eq!(url_encode_path("/a b/п.txt"), "/a%20b/%D0%BF.txt");
    }

    #[test]
    fn escape_and_rand() {
        assert_eq!(
            html_escape("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
        let a = random_string(32);
        let b = random_string(32);
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
