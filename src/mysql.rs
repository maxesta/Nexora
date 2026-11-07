//! Управление MariaDB: создание каталога данных, запуск, остановка, SQL через клиент.

use crate::config::{Config, Paths};
use crate::genfiles;
use crate::setup::Bins;
use crate::util::{self, Logger, tail_file};
use std::fs::{self, File, OpenOptions};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
pub fn hide_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}
#[cfg(not(windows))]
pub fn hide_window(_cmd: &mut Command) {}

#[cfg(unix)]
fn is_root() -> bool {
    // Только чтение uid; mysqld отказывается работать от root без явного --user=root.
    unsafe { libc::geteuid() == 0 }
}
#[cfg(not(unix))]
fn is_root() -> bool {
    false
}

/// Первая строка вывода `программа <аргумент>`, например `php-cgi -v`.
pub fn version_line(bin: &Path, arg: &str) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.arg(arg).stdin(Stdio::null());
    hide_window(&mut cmd);
    let out = cmd.output().ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|s| s.trim().to_string())
}

fn client_args(cfg: &Config) -> Vec<String> {
    vec![
        "--no-defaults".into(),
        "-u".into(),
        "root".into(),
        "-h".into(),
        "127.0.0.1".into(),
        "-P".into(),
        cfg.mariadb.port.to_string(),
        "--protocol=tcp".into(),
    ]
}

fn client_cmd(bin: &Path, cfg: &Config) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(client_args(cfg));
    if !cfg.mariadb.root_password.is_empty() {
        cmd.env("MYSQL_PWD", &cfg.mariadb.root_password);
    }
    hide_window(&mut cmd);
    cmd
}

fn log_tail(paths: &Paths) -> String {
    let mut lines = tail_file(&paths.logs.join("mysql_error.log"), 12);
    if lines.is_empty() {
        lines = tail_file(&paths.logs.join("mysql_stdout.log"), 12);
    }
    lines.join("\n")
}

/// Создаёт системные таблицы при первом запуске (если папки data/mysql ещё нет).
pub fn init_datadir(paths: &Paths, bins: &Bins, log: &Logger) -> Result<(), String> {
    if paths.data.join("mysql").is_dir() {
        return Ok(());
    }
    let tool = bins
        .install_db
        .as_ref()
        .ok_or("не найдена программа mariadb-install-db / mysql_install_db")?;
    log.log("MariaDB: первый запуск — создаю системные базы данных...");
    let existed = paths.data.exists();
    let mut cmd = Command::new(tool);
    cmd.arg(format!("--datadir={}", paths.data.display()));
    if !cfg!(windows) {
        cmd.arg("--no-defaults")
            .arg("--auth-root-authentication-method=normal")
            .arg("--skip-test-db");
        if is_root() {
            cmd.arg("--user=root");
        }
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    hide_window(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("не удалось запустить {}: {e}", tool.display()))?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::write(paths.logs.join("mysql_install.log"), &text);
    if !out.status.success() {
        if !existed {
            let _ = fs::remove_dir_all(&paths.data);
        }
        let tail: Vec<&str> = text.lines().rev().take(8).collect();
        return Err(format!(
            "создание базы данных не удалось (код {:?}):\n{}",
            out.status.code(),
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        ));
    }
    Ok(())
}

/// Запускает mysqld и ждёт, пока порт начнёт принимать соединения.
pub fn start(paths: &Paths, cfg: &Config, bins: &Bins, log: &Logger) -> Result<Child, String> {
    let mysqld = bins.mysqld.as_ref().ok_or("MariaDB не установлена")?;
    genfiles::write_if_changed(&genfiles::my_ini_path(paths), &genfiles::my_ini(paths, cfg))
        .map_err(|e| format!("my.ini: {e}"))?;
    init_datadir(paths, bins, log)?;

    let out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.logs.join("mysql_stdout.log"))
        .map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(mysqld);
    cmd.arg(format!("--defaults-file={}", genfiles::my_ini_path(paths).display())); // обязательно первым
    if is_root() {
        cmd.arg("--user=root");
    }
    cmd.stdin(Stdio::null()).stdout(out).stderr(err);
    hide_window(&mut cmd);
    log.log(&format!("MariaDB: запуск {}", mysqld.display()));
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("не удалось запустить {}: {e}", mysqld.display()))?;

    let t0 = Instant::now();
    loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!(
                "MariaDB завершилась сразу после запуска (код {:?}).\n{}",
                st.code(),
                log_tail(paths)
            ));
        }
        if util::port_open("127.0.0.1", cfg.mariadb.port) {
            return Ok(child);
        }
        if t0.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "MariaDB не начала принимать соединения за 90 секунд.\n{}",
                log_tail(paths)
            ));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// Останавливает MariaDB корректно (`mariadb-admin shutdown`), при неудаче — принудительно.
pub fn stop(cfg: &Config, bins: &Bins, child: Option<&mut Child>, log: &Logger) {
    log.log("MariaDB: остановка...");
    if let Some(admin) = &bins.admin {
        let mut cmd = client_cmd(admin, cfg);
        cmd.arg("shutdown")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = cmd.status();
    }
    let deadline = Instant::now() + Duration::from_secs(40);
    match child {
        Some(c) => {
            while Instant::now() < deadline {
                if matches!(c.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(200));
            }
            log.log("MariaDB: не остановилась вовремя, завершаю принудительно");
            let _ = c.kill();
            let _ = c.wait();
        }
        None => {
            while Instant::now() < deadline && util::port_open("127.0.0.1", cfg.mariadb.port) {
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

/// Выполняет SQL через клиент `mariadb`; возвращает вывод (без заголовков столбцов).
pub fn run_sql(bins: &Bins, cfg: &Config, sql: &str) -> Result<String, String> {
    let client = bins.client.as_ref().ok_or("не найден клиент mariadb / mysql")?;
    let mut cmd = client_cmd(client, cfg);
    cmd.args(["-B", "-N", "-e", sql]).stdin(Stdio::null());
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Выполняет SQL-файл (аналог `mysql < file.sql`).
pub fn run_sql_file(bins: &Bins, cfg: &Config, file: &Path) -> Result<(), String> {
    let client = bins.client.as_ref().ok_or("не найден клиент mariadb / mysql")?;
    let f = File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut cmd = client_cmd(client, cfg);
    cmd.stdin(Stdio::from(f));
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Создаёт служебную базу phpmyadmin (закладки, история, связи). Не критично при ошибке.
pub fn ensure_pma_storage(paths: &Paths, cfg: &Config, bins: &Bins, log: &Logger) {
    if paths.data.join("phpmyadmin").is_dir() {
        return;
    }
    let sql = paths.pma.join("sql").join("create_tables.sql");
    if !sql.is_file() {
        return;
    }
    match run_sql_file(bins, cfg, &sql) {
        Ok(()) => log.log("phpMyAdmin: служебная база «phpmyadmin» создана"),
        Err(e) => log.log(&format!(
            "phpMyAdmin: служебную базу создать не удалось (не критично): {e}"
        )),
    }
}
