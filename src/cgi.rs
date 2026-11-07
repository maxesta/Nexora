//! Запуск php-cgi по протоколу CGI/1.1 (так же работает mod_cgi в Apache).

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

pub struct CgiCtx {
    pub php_cgi: PathBuf,
    pub ini_file: PathBuf,
    pub stderr_log: PathBuf,
    /// Дополнительные переменные окружения для PHP (например, RXAMPP_DB_PORT).
    pub extra_env: Vec<(String, String)>,
}

pub struct CgiRequest<'a> {
    pub script_file: &'a Path,
    pub script_name: &'a str,
    pub path_info: &'a str,
    pub method: &'a str,
    pub query: &'a str,
    pub request_uri: &'a str,
    pub headers: &'a [(String, String)],
    pub remote: Option<SocketAddr>,
    /// Файл с телом запроса (уже сохранён на диск) и его длина.
    pub body_file: Option<&'a Path>,
    pub body_len: u64,
    pub docroot: &'a Path,
    pub server_name: &'a str,
    pub server_port: u16,
}

pub struct CgiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: CgiBody,
    /// Строки, которые PHP напечатал до заголовков (например, предупреждения при старте).
    pub junk: Vec<String>,
}

/// Тело ответа = stdout процесса. При закрытии процесс завершается (если клиент ушёл).
pub struct CgiBody {
    out: BufReader<ChildStdout>,
    child: Child,
}

impl Read for CgiBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.out.read(buf)
    }
}

impl Drop for CgiBody {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Parsed {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub junk: Vec<String>,
    pub complete: bool,
}

fn split_header(line: &[u8]) -> Option<(String, String)> {
    let pos = line.iter().position(|&b| b == b':')?;
    let name = &line[..pos];
    let ok = !name.is_empty()
        && name
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&b));
    if !ok {
        return None;
    }
    let value = String::from_utf8_lossy(&line[pos + 1..]).trim().to_string();
    Some((String::from_utf8_lossy(name).into_owned(), value))
}

/// Читает блок заголовков CGI до пустой строки.
pub fn parse_headers<R: BufRead>(r: &mut R) -> io::Result<Parsed> {
    let mut p = Parsed {
        status: 0,
        headers: Vec::new(),
        junk: Vec::new(),
        complete: false,
    };
    let mut total = 0usize;
    loop {
        let mut buf = Vec::new();
        let n = r.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        total += n;
        if total > 256 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "слишком длинные заголовки CGI",
            ));
        }
        while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
            buf.pop();
        }
        if buf.is_empty() {
            p.complete = true;
            break;
        }
        match split_header(&buf) {
            Some((k, v)) if k.eq_ignore_ascii_case("status") => {
                p.status = v.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(200);
            }
            Some((k, v)) => p.headers.push((k, v)),
            None => p.junk.push(String::from_utf8_lossy(&buf).into_owned()),
        }
    }
    if p.status == 0 {
        let redirect = p.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("location"));
        p.status = if redirect { 302 } else { 200 };
    }
    Ok(p)
}

fn build_env(ctx: &CgiCtx, req: &CgiRequest) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let mut set = |k: &str, v: String| {
        if !v.contains('\0') {
            env.insert(k.to_string(), v);
        }
    };
    set("GATEWAY_INTERFACE", "CGI/1.1".into());
    set("SERVER_SOFTWARE", format!("rxampp/{}", env!("CARGO_PKG_VERSION")));
    set("SERVER_NAME", req.server_name.to_string());
    set("SERVER_PORT", req.server_port.to_string());
    set("SERVER_PROTOCOL", "HTTP/1.1".into());
    set("REQUEST_METHOD", req.method.to_string());
    set("REQUEST_URI", req.request_uri.to_string());
    set("QUERY_STRING", req.query.to_string());
    set("SCRIPT_NAME", req.script_name.to_string());
    set("SCRIPT_FILENAME", req.script_file.to_string_lossy().into_owned());
    set("DOCUMENT_ROOT", req.docroot.to_string_lossy().into_owned());
    set("REDIRECT_STATUS", "200".into());
    if !req.path_info.is_empty() {
        set("PATH_INFO", req.path_info.to_string());
        let tr = req.docroot.join(req.path_info.trim_start_matches('/'));
        set("PATH_TRANSLATED", tr.to_string_lossy().into_owned());
    }
    if let Some(a) = req.remote {
        set("REMOTE_ADDR", a.ip().to_string());
        set("REMOTE_PORT", a.port().to_string());
    }
    if req.body_len > 0 || matches!(req.method, "POST" | "PUT" | "PATCH") {
        set("CONTENT_LENGTH", req.body_len.to_string());
    }
    set(
        "PHPRC",
        ctx.ini_file
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );

    let mut http: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in req.headers {
        let lname = name.to_ascii_lowercase();
        match lname.as_str() {
            "content-type" => {
                if !value.contains('\0') {
                    env.insert("CONTENT_TYPE".into(), value.clone());
                }
                continue;
            }
            "content-length" | "proxy" => continue, // длину считаем сами; Proxy — защита от httpoxy
            _ => {}
        }
        let key = format!("HTTP_{}", lname.to_ascii_uppercase().replace('-', "_"));
        if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') || value.contains('\0') {
            continue;
        }
        let sep = if key == "HTTP_COOKIE" { "; " } else { ", " };
        http.entry(key)
            .and_modify(|v| {
                v.push_str(sep);
                v.push_str(value);
            })
            .or_insert_with(|| value.clone());
    }
    env.extend(http);
    env
}

/// Запускает php-cgi и читает заголовки ответа. Тело отдаётся потоком.
pub fn run(ctx: &CgiCtx, req: &CgiRequest) -> Result<CgiResponse, String> {
    let script_dir = req.script_file.parent().unwrap_or_else(|| Path::new("."));
    let stdin = match req.body_file {
        Some(p) => File::open(p)
            .map(Stdio::from)
            .map_err(|e| format!("не удалось открыть тело запроса: {e}"))?,
        None => Stdio::null(),
    };
    let stderr = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ctx.stderr_log)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());

    let mut cmd = Command::new(&ctx.php_cgi);
    cmd.arg("-c")
        .arg(&ctx.ini_file)
        .current_dir(script_dir)
        .envs(ctx.extra_env.iter().cloned())
        .envs(build_env(ctx, req))
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(stderr);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("не удалось запустить {}: {e}", ctx.php_cgi.display()))?;
    let stdout = child.stdout.take().ok_or("нет stdout у php-cgi")?;
    let mut body = CgiBody {
        out: BufReader::new(stdout),
        child,
    };

    let parsed = parse_headers(&mut body.out).map_err(|e| format!("ошибка чтения ответа PHP: {e}"))?;
    if parsed.headers.is_empty() && !parsed.complete {
        let code = body.child.wait().ok().and_then(|s| s.code());
        let mut msg = match code {
            Some(c) => format!("php-cgi завершился без ответа (код {c})."),
            None => "php-cgi завершился без ответа.".to_string(),
        };
        if cfg!(windows) {
            msg.push_str(" Если PHP не стартует — установите «Microsoft Visual C++ Redistributable 2015-2022 (x64)».");
        }
        if !parsed.junk.is_empty() {
            msg.push_str(&format!(" Вывод: {}", parsed.junk.join(" | ")));
        }
        return Err(msg);
    }
    Ok(CgiResponse {
        status: parsed.status,
        headers: parsed.headers,
        body,
        junk: parsed.junk,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_status_and_headers() {
        let raw = b"Status: 404 Not Found\r\nContent-type: text/html\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\n\r\nBODY";
        let mut c = Cursor::new(&raw[..]);
        let p = parse_headers(&mut c).unwrap();
        assert_eq!(p.status, 404);
        assert!(p.complete);
        assert_eq!(p.headers.len(), 3);
        let mut rest = String::new();
        c.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "BODY");
    }

    #[test]
    fn location_implies_302_and_lf_only() {
        let mut c = Cursor::new(&b"Location: /x\n\n"[..]);
        let p = parse_headers(&mut c).unwrap();
        assert_eq!(p.status, 302);
        assert_eq!(p.headers[0], ("Location".to_string(), "/x".to_string()));
    }

    #[test]
    fn junk_before_headers_is_separated() {
        let raw = b"PHP Warning:  PHP Startup: Unable to load dynamic library 'x' in Unknown on line 0\nX-Powered-By: PHP/8\nContent-type: text/html\n\nhi";
        let p = parse_headers(&mut Cursor::new(&raw[..])).unwrap();
        assert_eq!(p.junk.len(), 1);
        assert_eq!(p.headers.len(), 2);
    }

    #[test]
    fn empty_output_is_incomplete() {
        let p = parse_headers(&mut Cursor::new(&b""[..])).unwrap();
        assert!(!p.complete && p.headers.is_empty());
    }
}
