//! Центральный объект: запускает/останавливает веб-сервер и MariaDB, ставит компоненты.

use crate::cgi::CgiCtx;
use crate::config::{Config, Paths};
use crate::genfiles;
use crate::mysql;
use crate::setup::{self, Bins, Installer, Shared, Status};
use crate::util::{self, Logger, tail_file};
use crate::web::{WebCtx, WebServer};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

pub struct App {
    pub cfg: Config,
    pub paths: Paths,
    pub log: Arc<Logger>,
    pub install: Shared,
    /// Сигнал «завершить программу» (кнопка «Выход» в панели).
    pub quit: mpsc::Sender<()>,
    web: Mutex<Option<WebServer>>,
    web_port: AtomicU16,
    mysql: Mutex<Option<Child>>,
    /// MariaDB осталась запущенной от прошлого раза (наш pid-файл + занятый порт).
    mysql_adopted: AtomicBool,
    /// Переходные состояния «starting»/«stopping» для панели: (web, mysql).
    trans: Mutex<(String, String)>,
    /// Одна операция управления за раз.
    op: Mutex<()>,
    versions: Mutex<(Option<String>, Option<String>)>,
}

impl App {
    pub fn new(root: PathBuf, cfg: Config, quit: mpsc::Sender<()>) -> Result<Arc<App>, String> {
        let paths = Paths::new(&root, &cfg);
        paths
            .create_dirs()
            .map_err(|e| format!("не удалось создать папки в {}: {e}", root.display()))?;
        let log = Arc::new(Logger::new(Some(&paths.logs.join("rxampp.log"))));
        Ok(Arc::new(App {
            cfg,
            paths,
            log,
            install: Arc::new(Mutex::new(Status::default())),
            quit,
            web: Mutex::new(None),
            web_port: AtomicU16::new(0),
            mysql: Mutex::new(None),
            mysql_adopted: AtomicBool::new(false),
            trans: Mutex::new((String::new(), String::new())),
            op: Mutex::new(()),
            versions: Mutex::new((None, None)),
        }))
    }

    pub fn bins(&self) -> Bins {
        setup::locate(&self.paths)
    }

    fn set_trans(&self, which: &str, state: &str) {
        if let Ok(mut t) = self.trans.lock() {
            if which == "web" {
                t.0 = state.to_string();
            } else {
                t.1 = state.to_string();
            }
        }
    }

    // ───────────── MariaDB ─────────────

    pub fn mysql_running(&self) -> bool {
        let open = util::port_open("127.0.0.1", self.cfg.mariadb.port);
        let Ok(mut g) = self.mysql.lock() else { return false };
        if let Some(c) = g.as_mut() {
            if matches!(c.try_wait(), Ok(Some(_))) {
                *g = None;
            }
        }
        if !open {
            if g.is_none() {
                self.mysql_adopted.store(false, Ordering::SeqCst);
            }
            return false;
        }
        g.is_some() || self.mysql_adopted.load(Ordering::SeqCst)
    }

    pub fn start_mysql(&self) -> Result<(), String> {
        let _op = self.op.lock().map_err(|_| "внутренняя ошибка (блокировка)")?;
        if self.mysql_running() {
            return Ok(());
        }
        self.set_trans("mysql", "starting");
        let r = self.start_mysql_inner();
        self.set_trans("mysql", "");
        if let Err(e) = &r {
            self.log.log(&format!("MariaDB: ошибка запуска: {e}"));
        }
        r
    }

    fn start_mysql_inner(&self) -> Result<(), String> {
        let bins = self.bins();
        if bins.mysqld.is_none() {
            return Err("MariaDB не установлена. Нажмите «Установить компоненты» (или: rxampp install).".into());
        }
        let port = self.cfg.mariadb.port;
        if util::port_open("127.0.0.1", port) {
            if self.paths.tmp.join("mysql.pid").is_file() {
                self.log
                    .log("MariaDB уже запущена (осталась от прошлого запуска) — использую её");
                self.mysql_adopted.store(true, Ordering::SeqCst);
                return Ok(());
            }
            return Err(format!(
                "порт {port} занят другой программой (возможно, XAMPP или MySQL). Остановите её или измените [mariadb] port в rxampp.toml"
            ));
        }
        let child = mysql::start(&self.paths, &self.cfg, &bins, &self.log)?;
        if let Ok(mut g) = self.mysql.lock() {
            *g = Some(child);
        }
        self.log
            .log(&format!("MariaDB запущена, порт {port}, пользователь root"));
        // Проверка входа под root — сразу видно, если пароль/права не такие, как ожидаются.
        match mysql::run_sql(&bins, &self.cfg, "SELECT VERSION()") {
            Ok(v) => self.log.log(&format!("MariaDB: вход под root работает (версия {v})")),
            Err(e) => self.log.log(&format!(
                "MariaDB: войти под root не удалось: {e}\n  Если вы задавали пароль root — впишите его в rxampp.toml ([mariadb] root_password)"
            )),
        }
        mysql::ensure_pma_storage(&self.paths, &self.cfg, &bins, &self.log);
        self.write_pma_config();
        Ok(())
    }

    pub fn stop_mysql(&self) {
        let Ok(_op) = self.op.lock() else { return };
        let child = self.mysql.lock().ok().and_then(|mut g| g.take());
        let adopted = self.mysql_adopted.swap(false, Ordering::SeqCst);
        if child.is_none() && !adopted {
            return; // запущено не нами — не трогаем
        }
        self.set_trans("mysql", "stopping");
        let mut child = child;
        mysql::stop(&self.cfg, &self.bins(), child.as_mut(), &self.log);
        self.set_trans("mysql", "");
        self.log.log("MariaDB остановлена");
    }

    // ───────────── веб-сервер ─────────────

    pub fn web_running(&self) -> bool {
        self.web.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn web_url(&self) -> String {
        match self.web_port.load(Ordering::SeqCst) {
            0 => String::new(),
            80 => "http://localhost/".into(),
            p => format!("http://localhost:{p}/"),
        }
    }

    fn write_pma_config(&self) {
        if !setup::pma_installed(&self.paths) {
            return;
        }
        let pmadb = self.paths.data.join("phpmyadmin").is_dir();
        let secret = genfiles::pma_secret(&self.paths);
        let text = genfiles::pma_config(&self.paths, &self.cfg, &secret, pmadb);
        if let Err(e) = genfiles::write_if_changed(&self.paths.pma.join("config.inc.php"), &text) {
            self.log
                .log(&format!("phpMyAdmin: не удалось записать config.inc.php: {e}"));
        }
    }

    fn bind_web(&self) -> Result<(TcpListener, u16), String> {
        let w = &self.cfg.web;
        let mut ports = vec![w.port];
        if w.fallback_port != 0 && w.fallback_port != w.port {
            ports.push(w.fallback_port);
        }
        let mut last = String::new();
        for p in ports {
            if util::port_open("127.0.0.1", p) {
                last = format!("порт {p} уже занят другой программой");
                continue;
            }
            match TcpListener::bind((w.bind.as_str(), p)) {
                Ok(l) => {
                    if p != w.port {
                        self.log
                            .log(&format!("web: порт {} недоступен ({last}), использую {p}", w.port));
                    }
                    return Ok((l, p));
                }
                Err(e) => last = format!("порт {p}: {e}"),
            }
        }
        Err(format!(
            "не удалось занять порт сайта ({last}). Измените [web] port в rxampp.toml"
        ))
    }

    /// Запускает веб-сервер. Возвращает адрес сайта.
    pub fn start_web(&self) -> Result<String, String> {
        let _op = self.op.lock().map_err(|_| "внутренняя ошибка (блокировка)")?;
        if self.web_running() {
            return Ok(self.web_url());
        }
        self.set_trans("web", "starting");
        let r = self.start_web_inner();
        self.set_trans("web", "");
        if let Err(e) = &r {
            self.log.log(&format!("web: ошибка запуска: {e}"));
        }
        r
    }

    fn start_web_inner(&self) -> Result<String, String> {
        let (p, c) = (&self.paths, &self.cfg);
        let bins = self.bins();
        genfiles::write_if_changed(&genfiles::php_ini_path(p), &genfiles::php_ini(p, c))
            .map_err(|e| format!("php.ini: {e}"))?;
        self.write_pma_config();
        genfiles::write_dashboard_if_empty(p).map_err(|e| format!("не удалось создать стартовую страницу: {e}"))?;

        let cgi = bins.php_cgi.map(|php| CgiCtx {
            php_cgi: php,
            ini_file: genfiles::php_ini_path(p),
            stderr_log: p.logs.join("php_stderr.log"),
            extra_env: vec![("RXAMPP_DB_PORT".into(), c.mariadb.port.to_string())],
        });
        if cgi.is_none() {
            self.log
                .log("web: php-cgi не найден — PHP-страницы работать не будут (нужна установка компонентов)");
        }
        let mut aliases = Vec::new();
        if setup::pma_installed(p) {
            aliases.push(("phpmyadmin".to_string(), p.pma.clone()));
        }
        let (listener, port) = self.bind_web()?;
        let access = OpenOptions::new()
            .create(true)
            .append(true)
            .open(p.logs.join("access.log"))
            .ok();
        let ctx = Arc::new(WebCtx {
            docroot: p.htdocs.clone(),
            aliases,
            index: c.web.index.clone(),
            listing: c.web.directory_listing,
            front: c.web.front_controller,
            cgi,
            tmp_dir: p.tmp.clone(),
            port,
            log: self.log.clone(),
            access: Mutex::new(access),
        });
        let srv = WebServer::start(ctx, listener, c.web.workers)?;
        if let Ok(mut g) = self.web.lock() {
            *g = Some(srv);
        }
        self.web_port.store(port, Ordering::SeqCst);
        let url = self.web_url();
        self.log.log(&format!(
            "Веб-сервер запущен: {url}  (папка сайтов: {})",
            p.htdocs.display()
        ));
        Ok(url)
    }

    pub fn stop_web(&self) {
        let Ok(_op) = self.op.lock() else { return };
        let srv = self.web.lock().ok().and_then(|mut g| g.take());
        if let Some(srv) = srv {
            self.set_trans("web", "stopping");
            srv.stop();
            self.set_trans("web", "");
            self.web_port.store(0, Ordering::SeqCst);
            self.log.log("Веб-сервер остановлен");
        }
    }

    // ───────────── установка и автозапуск ─────────────

    /// Ставит недостающие компоненты (блокирует до конца). Состояние видно в `self.install`.
    pub fn install_components(&self) -> Result<Vec<String>, String> {
        let _op = self.op.lock().map_err(|_| "внутренняя ошибка (блокировка)")?;
        if let Ok(mut s) = self.install.lock() {
            *s = Status {
                active: true,
                step: "Подготовка".into(),
                ..Status::default()
            };
        }
        let inst = Installer {
            cfg: &self.cfg,
            paths: &self.paths,
            st: self.install.clone(),
            log: &self.log,
        };
        let r = inst.install_all();
        if let Ok(mut s) = self.install.lock() {
            s.active = false;
            s.done = r.is_ok();
            s.error = r.as_ref().err().cloned();
        }
        match &r {
            Ok(notes) => notes.iter().for_each(|n| self.log.log(&format!("внимание: {n}"))),
            Err(e) => self.log.log(&format!("установка не удалась: {e}")),
        }
        r
    }

    pub fn components_missing(&self) -> bool {
        let b = self.bins();
        b.php_cgi.is_none() || b.mysqld.is_none() || !setup::pma_installed(&self.paths)
    }

    pub fn spawn_install(self: &Arc<Self>) {
        if self.install.lock().map(|s| s.active).unwrap_or(false) {
            return;
        }
        let app = self.clone();
        thread::spawn(move || {
            let _ = app.install_components();
        });
    }

    /// Первый запуск: доустановить компоненты, затем запустить MariaDB и сайт.
    pub fn autostart(self: &Arc<Self>) {
        if self.components_missing() {
            let _ = self.install_components();
        }
        let _ = self.start_mysql();
        let _ = self.start_web();
    }

    pub fn shutdown(&self) {
        self.stop_web();
        self.stop_mysql();
    }

    // ───────────── состояние для панели ─────────────

    fn versions(&self, bins: &Bins) -> (Option<String>, Option<String>) {
        let Ok(mut v) = self.versions.lock() else {
            return (None, None);
        };
        if v.0.is_none() {
            v.0 = bins
                .php_cgi
                .as_ref()
                .and_then(|b| mysql::version_line(b, "-v"))
                .and_then(|l| l.split_whitespace().nth(1).map(str::to_string));
        }
        if v.1.is_none() {
            v.1 = bins
                .mysqld
                .as_ref()
                .and_then(|b| mysql::version_line(b, "--version"))
                .and_then(|l| {
                    l.split_once("Ver ")
                        .and_then(|(_, r)| r.split_whitespace().next().map(str::to_string))
                });
        }
        v.clone()
    }

    pub fn status(&self) -> Value {
        let bins = self.bins();
        let (php_v, db_v) = self.versions(&bins);
        let (tw, tm) = self.trans.lock().map(|t| t.clone()).unwrap_or_default();
        let web_up = self.web_running();
        let db_up = self.mysql_running();
        let state = |t: &str, up: bool| {
            if !t.is_empty() {
                t.to_string()
            } else if up {
                "running".into()
            } else {
                "stopped".into()
            }
        };
        let install = self.install.lock().map(|s| s.clone()).unwrap_or_default();
        json!({
            "web": { "state": state(&tw, web_up), "port": self.web_port.load(Ordering::SeqCst), "url": self.web_url() },
            "mysql": { "state": state(&tm, db_up), "port": self.cfg.mariadb.port },
            "php": { "installed": bins.php_cgi.is_some(), "version": php_v },
            "mariadb": { "installed": bins.mysqld.is_some(), "version": db_v },
            "phpmyadmin": { "installed": setup::pma_installed(&self.paths) },
            "install": install,
            "paths": { "root": self.paths.root.to_string_lossy(), "htdocs": self.paths.htdocs.to_string_lossy(),
                       "import": self.paths.import.to_string_lossy() },
            "logs": {
                "app": self.log.tail(100),
                "mysql": tail_file(&self.paths.logs.join("mysql_error.log"), 80),
                "php": tail_file(&self.paths.logs.join("php_error.log"), 80),
                "access": tail_file(&self.paths.logs.join("access.log"), 80),
            },
        })
    }

    /// Только для CLI: удалить временные файлы загрузки.
    pub fn cleanup_downloads(&self) {
        let _ = fs::remove_dir(&self.paths.downloads);
    }
}
