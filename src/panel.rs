//! Панель управления (аналог XAMPP Control Panel): страница + JSON API на localhost.

use crate::app::App;
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const PAGE: &str = include_str!("panel.html");

/// Запускает панель в фоновых потоках. Возвращает выбранный порт.
pub fn start(app: Arc<App>) -> Result<u16, String> {
    let first = app.cfg.panel.port;
    let mut last = String::new();
    for port in first..first.saturating_add(10) {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                let server = Arc::new(Server::from_listener(listener, None).map_err(|e| e.to_string())?);
                for i in 0..4 {
                    let (server, app) = (server.clone(), app.clone());
                    thread::Builder::new()
                        .name(format!("panel-{i}"))
                        .spawn(move || {
                            while let Ok(req) = server.recv() {
                                handle(&app, port, req);
                            }
                        })
                        .map_err(|e| e.to_string())?;
                }
                return Ok(port);
            }
            Err(e) => last = format!("порт {port}: {e}"),
        }
    }
    Err(format!(
        "не удалось занять порт панели ({last}). Измените [panel] port в nexora.toml"
    ))
}

fn header_of(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.to_string())
}

fn reply(req: Request, status: u16, content_type: &str, body: String) {
    let mut r = Response::from_string(body).with_status_code(StatusCode(status));
    for (k, v) in [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
    ] {
        if let Ok(h) = Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            r.add_header(h);
        }
    }
    let _ = req.respond(r);
}

fn handle(app: &Arc<App>, port: u16, req: Request) {
    // Защита от DNS-rebinding: принимаем только обращения по localhost / 127.0.0.1.
    let host = header_of(&req, "host").unwrap_or_default().to_ascii_lowercase();
    if host != format!("localhost:{port}") && host != format!("127.0.0.1:{port}") {
        return reply(
            req,
            403,
            "text/plain; charset=utf-8",
            "Forbidden: открывайте панель по адресу http://localhost".into(),
        );
    }
    let path = req.url().split('?').next().unwrap_or("/").to_string();
    let method = req.method().clone();
    match (method, path.as_str()) {
        (Method::Get, "/") => reply(req, 200, "text/html; charset=utf-8", PAGE.to_string()),
        (Method::Get, "/api/status") => reply(req, 200, "application/json", app.status().to_string()),
        (Method::Post, p) if p.starts_with("/api/") => {
            // Заголовок, который чужая страница не сможет добавить без CORS-запроса (защита от CSRF).
            if header_of(&req, "x-nexora").as_deref() != Some("1") {
                return reply(
                    req,
                    403,
                    "application/json",
                    r#"{"ok":false,"error":"forbidden"}"#.into(),
                );
            }
            let ok = act(app, &p["/api/".len()..]);
            let code = if ok { 202 } else { 404 };
            reply(req, code, "application/json", format!("{{\"ok\":{ok}}}"));
        }
        _ => reply(req, 404, "text/plain; charset=utf-8", "Not found".into()),
    }
}

/// Действие выполняется в фоне — панель сразу отвечает, а состояние видно в /api/status.
fn act(app: &Arc<App>, what: &str) -> bool {
    let app = app.clone();
    let task: Box<dyn FnOnce() + Send> = match what {
        "start/web" => Box::new(move || {
            let _ = app.start_web();
        }),
        "stop/web" => Box::new(move || app.stop_web()),
        "start/mysql" => Box::new(move || {
            let _ = app.start_mysql();
        }),
        "stop/mysql" => Box::new(move || app.stop_mysql()),
        "start/all" => Box::new(move || {
            let _ = app.start_mysql();
            let _ = app.start_web();
        }),
        "stop/all" => Box::new(move || {
            app.stop_web();
            app.stop_mysql();
        }),
        "install" => Box::new(move || app.spawn_install()),
        "quit" => Box::new(move || {
            let _ = app.quit.send(());
        }),
        _ => return false,
    };
    thread::spawn(task);
    true
}
