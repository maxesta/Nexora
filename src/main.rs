//! rxampp — локальный сервер для PHP-разработки, написанный на Rust (аналог XAMPP):
//! веб-сервер + PHP + MariaDB + phpMyAdmin и панель управления.

// На Windows — программа без окна консоли (живёт в трее); из терминала вывод по-прежнему виден.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod cgi;
mod config;
mod genfiles;
mod mysql;
mod panel;
mod setup;
mod tray;
mod util;
mod web;

use app::App;
use config::Config;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "rxampp — локальный сервер для PHP: веб-сервер + PHP + MariaDB + phpMyAdmin

Использование:
  rxampp [run]        запустить панель, MariaDB и сайт (по умолчанию)
  rxampp install      только скачать и настроить компоненты
  rxampp status       показать, какие компоненты найдены

Параметры:
  --root <папка>      где хранить htdocs, данные и компоненты
                      (по умолчанию — папка с rxampp.exe)
  --no-browser        не открывать панель в браузере
  --no-autostart      открыть только панель, ничего не запускать
  -h, --help          эта справка
  -V, --version       версия

Настройки: файл rxampp.toml в рабочей папке (создаётся при первом запуске).
";

struct Opts {
    cmd: String,
    root: Option<PathBuf>,
    no_browser: bool,
    no_autostart: bool,
}

fn parse_args() -> Result<Opts, String> {
    let mut o = Opts {
        cmd: "run".into(),
        root: None,
        no_browser: false,
        no_autostart: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" | "help" => o.cmd = "help".into(),
            "-V" | "--version" | "version" => o.cmd = "version".into(),
            "run" | "install" | "status" => o.cmd = a.clone(),
            "--root" => o.root = Some(it.next().ok_or("после --root нужно указать папку")?.into()),
            "--no-browser" => o.no_browser = true,
            "--no-autostart" => o.no_autostart = true,
            s if s.starts_with("--root=") => o.root = Some(PathBuf::from(&s["--root=".len()..])),
            other => return Err(format!("неизвестный аргумент: {other}")),
        }
    }
    Ok(o)
}

/// Рабочая папка: RXAMPP_HOME, иначе папка с программой (но не `target/`), иначе текущая.
fn default_root() -> PathBuf {
    if let Some(v) = std::env::var_os("RXAMPP_HOME") {
        return PathBuf::from(v);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let in_target = dir.ancestors().any(|a| a.file_name().is_some_and(|n| n == "target"));
            if !in_target {
                return dir.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Сообщение об ошибке; на Windows ждём Enter, чтобы окно не закрылось мгновенно.
fn fatal(msg: &str) -> i32 {
    eprintln!("\nОшибка: {msg}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                w(msg).as_ptr(),
                w("rxampp — ошибка").as_ptr(),
                MB_OK | MB_ICONERROR,
            )
        };
    }
    if cfg!(windows) && std::io::stdin().is_terminal() {
        eprint!("\nНажмите Enter, чтобы закрыть окно...");
        let _ = std::io::stderr().flush();
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    1
}

fn open_browser(url: &str) {
    let mut cmd;
    if cfg!(windows) {
        cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", url]);
    } else if cfg!(target_os = "macos") {
        cmd = Command::new("open");
        cmd.arg(url);
    } else {
        cmd = Command::new("xdg-open");
        cmd.arg(url);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    mysql::hide_window(&mut cmd);
    let _ = cmd.spawn();
}

fn main() {
    #[cfg(windows)]
    unsafe {
        // запуск из терминала: подключаемся к его консоли, чтобы видеть вывод и справку
        windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
    std::process::exit(real_main());
}

fn real_main() -> i32 {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n\n{HELP}");
            return 2;
        }
    };
    match opts.cmd.as_str() {
        "help" => {
            print!("{HELP}");
            return 0;
        }
        "version" => {
            println!("rxampp {VERSION}");
            return 0;
        }
        _ => {}
    }
    let root = match std::path::absolute(opts.root.clone().unwrap_or_else(default_root)) {
        Ok(r) => r,
        Err(e) => return fatal(&format!("неверный путь к папке: {e}")),
    };
    if let Err(e) = std::fs::create_dir_all(&root) {
        return fatal(&format!("не удалось создать папку {}: {e}", root.display()));
    }
    let cfg = match Config::load(&root) {
        Ok(c) => c,
        Err(e) => return fatal(&e),
    };
    let (tx, rx) = mpsc::channel::<()>();
    let app = match App::new(root, cfg, tx.clone()) {
        Ok(a) => a,
        Err(e) => return fatal(&e),
    };
    match opts.cmd.as_str() {
        "install" => cmd_install(&app),
        "status" => cmd_status(&app),
        _ => cmd_run(app, rx, tx, &opts),
    }
}

fn cmd_install(app: &Arc<App>) -> i32 {
    println!("Установка компонентов в {}", app.paths.root.display());
    let done = Arc::new(AtomicBool::new(false));
    let printer = {
        let (st, done) = (app.install.clone(), done.clone());
        thread::spawn(move || {
            let mut tick = 0u32;
            while !done.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(500));
                tick += 1;
                if tick % 10 == 0 {
                    if let Ok(s) = st.lock() {
                        if s.active && !s.step.is_empty() {
                            println!("  … {}", s.step);
                        }
                    }
                }
            }
        })
    };
    let r = app.install_components();
    done.store(true, Ordering::SeqCst);
    let _ = printer.join();
    app.cleanup_downloads();
    match r {
        Ok(notes) => {
            for n in notes {
                println!("! {n}");
            }
            println!("Готово. Запуск: rxampp");
            0
        }
        Err(e) => fatal(&e),
    }
}

fn cmd_status(app: &Arc<App>) -> i32 {
    let b = app.bins();
    let show = |name: &str, p: &Option<PathBuf>| match p {
        Some(p) => println!("  {name:<14} {}", p.display()),
        None => println!("  {name:<14} не найден"),
    };
    println!("Папка: {}", app.paths.root.display());
    show("PHP (cgi)", &b.php_cgi);
    show("MariaDB", &b.mysqld);
    show("install-db", &b.install_db);
    show("admin", &b.admin);
    show("клиент", &b.client);
    println!(
        "  {:<14} {}",
        "phpMyAdmin",
        if setup::pma_installed(&app.paths) {
            "установлен"
        } else {
            "не найден"
        }
    );
    println!("  {:<14} {}", "htdocs", app.paths.htdocs.display());
    0
}

fn cmd_run(app: Arc<App>, rx: Receiver<()>, tx: Sender<()>, opts: &Opts) -> i32 {
    static STOPPING: AtomicBool = AtomicBool::new(false);
    let handler_tx = tx.clone();
    if let Err(e) = ctrlc::set_handler(move || {
        if STOPPING.swap(true, Ordering::SeqCst) {
            std::process::exit(130); // второй Ctrl+C — выйти немедленно
        }
        let _ = handler_tx.send(());
    }) {
        app.log.log(&format!("не удалось установить обработчик Ctrl+C: {e}"));
    }

    let port = match panel::start(app.clone()) {
        Ok(p) => p,
        Err(e) => return fatal(&e),
    };
    let panel_url = format!("http://localhost:{port}/");
    println!("\n  rxampp {VERSION}");
    println!("  Папка:   {}", app.paths.root.display());
    println!("  Панель:  {panel_url}");
    println!("  Ctrl+C или «Выход» в панели — остановить всё\n");
    if cfg!(windows) && !app.paths.root.to_string_lossy().is_ascii() {
        let w = "в пути к папке есть не латинские символы — у MariaDB и PHP на Windows с такими путями бывают проблемы. \
                 Надёжнее перенести rxampp в папку вроде C:\\rxampp";
        println!("  ! {w}\n");
        app.log.log(&format!("предупреждение: {w}"));
    }

    if !opts.no_autostart {
        let a = app.clone();
        thread::spawn(move || a.autostart());
    }
    if app.cfg.panel.open_browser && !opts.no_browser {
        open_browser(&panel_url);
    }

    tray::run(&panel_url, &rx);
    app.log.log("Завершение работы...");
    if app.install.lock().map(|s| s.active).unwrap_or(false) {
        app.log
            .log("Идёт установка — прерываю (недокачанные файлы будут перекачаны при следующем запуске)");
        return 0;
    }
    app.shutdown();
    app.log.log("Готово. До встречи!");
    0
}
