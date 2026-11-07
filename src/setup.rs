//! Установка компонентов: поиск готовых программ, скачивание, проверка SHA-256, распаковка.

use crate::config::{Config, Paths};
use crate::util::{Logger, find_bin, which};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Состояние установки для панели.
#[derive(Clone, Default, Debug, serde::Serialize)]
pub struct Status {
    pub active: bool,
    pub step: String,
    pub pct: Option<u8>,
    pub error: Option<String>,
    pub done: bool,
}
pub type Shared = Arc<Mutex<Status>>;

// ───────────────────────────── поиск программ ─────────────────────────────

#[derive(Clone, Debug, Default)]
pub struct Bins {
    pub php_cgi: Option<PathBuf>,
    pub mysqld: Option<PathBuf>,
    pub install_db: Option<PathBuf>,
    pub admin: Option<PathBuf>,
    pub client: Option<PathBuf>,
}

/// Сначала ищем в папках rxampp, затем (не на Windows) среди установленных в системе.
pub fn locate(paths: &Paths) -> Bins {
    let system = !cfg!(windows);
    let pick = |dir: &Path, names: &[&str]| find_bin(dir, names).or_else(|| if system { which(names) } else { None });
    Bins {
        php_cgi: pick(&paths.php, &["php-cgi"]),
        mysqld: pick(&paths.mariadb, &["mariadbd", "mysqld"]),
        install_db: pick(&paths.mariadb, &["mariadb-install-db", "mysql_install_db"]),
        admin: pick(&paths.mariadb, &["mariadb-admin", "mysqladmin"]),
        client: pick(&paths.mariadb, &["mariadb", "mysql"]),
    }
}

pub fn pma_installed(paths: &Paths) -> bool {
    paths.pma.join("index.php").is_file()
}

// ───────────────────────────── сеть ─────────────────────────────

/// HTTP-клиент. Прокси берётся из переменных окружения, кроме обращений к localhost.
fn agent_for(url: &str) -> ureq::Agent {
    let host = url.split("://").nth(1).unwrap_or("");
    let local = host.starts_with("127.0.0.1") || host.starts_with("localhost") || host.starts_with("[::1]");
    ureq::AgentBuilder::new()
        .user_agent(concat!("rxampp/", env!("CARGO_PKG_VERSION"), " (local dev stack)"))
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .try_proxy_from_env(!local)
        .build()
}

fn describe(e: ureq::Error, url: &str) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("{url}: сервер ответил HTTP {code}"),
        ureq::Error::Transport(t) => format!("{url}: {t}"),
    }
}

pub fn get_text(url: &str) -> Result<String, String> {
    agent_for(url)
        .get(url)
        .call()
        .map_err(|e| describe(e, url))?
        .into_string()
        .map_err(|e| format!("{url}: {e}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Скачивает файл (во временный `.part`), проверяет SHA-256, если он известен.
pub fn download(
    url: &str,
    dest: &Path,
    sha256: Option<&str>,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let resp = agent_for(url).get(url).call().map_err(|e| describe(e, url))?;
    let total: Option<u64> = resp.header("Content-Length").and_then(|v| v.parse().ok());
    let mut reader = resp.into_reader();
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let mut file = File::create(&part).map_err(|e| format!("не удалось создать {}: {e}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let (mut done, mut last) = (0u64, Instant::now() - Duration::from_secs(1));
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("{url}: загрузка прервалась: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("запись на диск: {e}"))?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() > Duration::from_millis(300) {
            progress(done, total);
            last = Instant::now();
        }
    }
    drop(file);
    progress(done, total);
    if let Some(t) = total {
        if t != done {
            let _ = fs::remove_file(&part);
            return Err(format!("{url}: файл скачан не полностью ({done} из {t} байт)"));
        }
    }
    if let Some(expected) = sha256 {
        let got = hex(hasher.finalize().as_slice());
        if !got.eq_ignore_ascii_case(expected.trim()) {
            let _ = fs::remove_file(&part);
            return Err(format!(
                "{url}: контрольная сумма SHA-256 не совпала (ожидалась {expected}, получена {got})"
            ));
        }
    }
    fs::rename(&part, dest).map_err(|e| format!("не удалось переименовать {}: {e}", part.display()))
}

// ───────────────────────────── распаковка ─────────────────────────────

/// Распаковывает zip в `dest`. Если все файлы лежат в одной общей папке — она отбрасывается.
#[cfg(test)]
pub fn extract_zip(zip_path: &Path, dest: &Path) -> Result<usize, String> {
    extract_zip_skipping(zip_path, dest, &[])
}

/// То же, но каталоги верхнего уровня из `skip` (после отбрасывания общей папки) не распаковываются.
pub fn extract_zip_skipping(zip_path: &Path, dest: &Path, skip: &[&str]) -> Result<usize, String> {
    let f = File::open(zip_path).map_err(|e| format!("{}: {e}", zip_path.display()))?;
    let mut ar =
        zip::ZipArchive::new(BufReader::new(f)).map_err(|e| format!("{}: не zip-архив ({e})", zip_path.display()))?;

    let mut top: Option<String> = None;
    let mut common = true;
    for i in 0..ar.len() {
        let e = ar.by_index_raw(i).map_err(|e| e.to_string())?;
        let name = e.name().replace('\\', "/");
        let Some((first, _)) = name.split_once('/') else {
            common = false;
            break;
        };
        match &top {
            None => top = Some(first.to_string()),
            Some(t) if t == first => {}
            _ => {
                common = false;
                break;
            }
        }
    }
    let strip = if common { top } else { None };

    fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut files = 0usize;
    for i in 0..ar.len() {
        let mut e = ar.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = e.enclosed_name() else { continue }; // защита от «../» (zip-slip)
        let rel = match &strip {
            Some(s) => match rel.strip_prefix(s) {
                Ok(r) => r.to_path_buf(),
                Err(_) => rel,
            },
            None => rel,
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let first = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase());
        if first.is_some_and(|f| skip.iter().any(|s| s.eq_ignore_ascii_case(&f))) {
            continue;
        }
        let out = dest.join(&rel);
        if e.is_dir() {
            fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        } else {
            if let Some(p) = out.parent() {
                fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
            }
            let mut o = File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            io::copy(&mut e, &mut o).map_err(|e| format!("{}: {e}", out.display()))?;
            files += 1;
        }
    }
    Ok(files)
}

/// Кладёт распакованную папку на место; старую (если есть) не удаляет, а переименовывает.
fn place(tmp: &Path, dest: &Path) -> Result<(), String> {
    if dest.exists() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let old = PathBuf::from(format!("{}.old{ts}", dest.display()));
        fs::rename(dest, &old).map_err(|e| format!("не удалось убрать старую папку {}: {e}", dest.display()))?;
    }
    fs::rename(tmp, dest).map_err(|e| {
        format!(
            "не удалось переместить {} -> {}: {e} (антивирус или открытый файл?)",
            tmp.display(),
            dest.display()
        )
    })
}

// ───────────────────────────── адреса ─────────────────────────────

pub struct PhpDl {
    pub url: String,
    pub sha256: Option<String>,
    pub version: String,
}

fn branch_key(k: &str) -> Option<(u32, u32)> {
    let (a, b) = k.split_once('.')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Разбирает releases.json с windows.php.net и выбирает NTS x64 zip для нужной ветки.
pub fn parse_php_releases(v: &Value, branch: &str) -> Result<PhpDl, String> {
    let obj = v.as_object().ok_or("releases.json: ожидался JSON-объект")?;
    let has_nts = |e: &Value| {
        e.as_object().is_some_and(|o| {
            o.iter()
                .any(|(k, x)| k.starts_with("nts-") && k.ends_with("-x64") && x.get("zip").is_some())
        })
    };
    let entry = match obj.get(branch).filter(|e| has_nts(e)) {
        Some(e) => e,
        None => obj
            .iter()
            .filter(|(k, e)| branch_key(k).is_some() && has_nts(e))
            .max_by_key(|(k, _)| branch_key(k))
            .map(|(_, e)| e)
            .ok_or("в releases.json не нашлось сборки PHP NTS x64")?,
    };
    let version = entry.get("version").and_then(Value::as_str).unwrap_or("?").to_string();
    let (_, build) = entry
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, x)| k.starts_with("nts-") && k.ends_with("-x64") && x.get("zip").is_some())
        .max_by(|a, b| a.0.cmp(b.0))
        .ok_or("нет сборки nts-*-x64")?;
    let zip = &build["zip"];
    let path = zip
        .get("path")
        .and_then(Value::as_str)
        .ok_or("в releases.json нет поля zip.path")?;
    Ok(PhpDl {
        url: format!("https://windows.php.net/downloads/releases/{path}"),
        sha256: zip.get("sha256").and_then(Value::as_str).map(str::to_string),
        version,
    })
}

pub fn mariadb_urls(cfg: &Config) -> Vec<String> {
    if !cfg.mariadb.url.is_empty() {
        return vec![cfg.mariadb.url.clone()];
    }
    let v = &cfg.mariadb.version;
    vec![
        format!("https://archive.mariadb.org/mariadb-{v}/winx64-packages/mariadb-{v}-winx64.zip"),
        format!("https://downloads.mariadb.org/rest-api/mariadb/{v}/mariadb-{v}-winx64.zip"),
    ]
}

pub fn pma_url(cfg: &Config) -> String {
    if !cfg.phpmyadmin.url.is_empty() {
        return cfg.phpmyadmin.url.clone();
    }
    let v = &cfg.phpmyadmin.version;
    format!("https://files.phpmyadmin.net/phpMyAdmin/{v}/phpMyAdmin-{v}-all-languages.zip")
}

// ───────────────────────────── установщик ─────────────────────────────

pub struct Installer<'a> {
    pub cfg: &'a Config,
    pub paths: &'a Paths,
    pub st: Shared,
    pub log: &'a Logger,
}

impl Installer<'_> {
    fn step(&self, text: &str, pct: Option<u8>) {
        if let Ok(mut s) = self.st.lock() {
            if s.step != text {
                self.log.log(text);
            }
            s.step = text.to_string();
            s.pct = pct;
        }
    }

    fn progress_cb<'b>(&'b self, label: &'b str) -> impl FnMut(u64, Option<u64>) + 'b {
        move |done, total| {
            let mb = |n: u64| n as f64 / 1_048_576.0;
            let (text, pct) = match total {
                Some(t) if t > 0 => (
                    format!("{label}: {:.0} / {:.0} МБ", mb(done), mb(t)),
                    Some((done * 100 / t) as u8),
                ),
                _ => (format!("{label}: {:.0} МБ", mb(done)), None),
            };
            if let Ok(mut s) = self.st.lock() {
                s.step = text;
                s.pct = pct;
            }
        }
    }

    /// Скачивает zip по первому рабочему адресу из списка.
    fn fetch(&self, label: &str, urls: &[String], sha: Option<&str>, dest: &Path) -> Result<(), String> {
        let mut errors = Vec::new();
        for url in urls {
            self.step(&format!("{label}: загрузка {url}"), Some(0));
            let mut cb = self.progress_cb(label);
            match download(url, dest, sha, &mut cb) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    self.log.log(&e.to_string());
                    errors.push(e);
                }
            }
        }
        Err(format!("{label}: не удалось скачать.\n  {}", errors.join("\n  ")))
    }

    fn unpack(&self, label: &str, zip: &Path, dest: &Path, skip: &[&str]) -> Result<(), String> {
        self.step(&format!("{label}: распаковка"), None);
        let tmp = PathBuf::from(format!("{}.tmp", dest.display()));
        let _ = fs::remove_dir_all(&tmp);
        let n = extract_zip_skipping(zip, &tmp, skip)?;
        place(&tmp, dest)?;
        self.log.log(&format!("{label}: распаковано файлов: {n}"));
        let _ = fs::remove_file(zip);
        Ok(())
    }

    fn install_php(&self) -> Result<(), String> {
        let zip = self.paths.downloads.join("php.zip");
        let (urls, sha) = if !self.cfg.php.url.is_empty() {
            (vec![self.cfg.php.url.clone()], None)
        } else {
            self.step("PHP: ищу последнюю версию на windows.php.net", None);
            let v: Value = serde_json::from_str(&get_text("https://windows.php.net/downloads/releases/releases.json")?)
                .map_err(|e| format!("releases.json: {e}"))?;
            let dl = parse_php_releases(&v, &self.cfg.php.branch)?;
            self.log.log(&format!("PHP {} (NTS x64)", dl.version));
            let archive = dl.url.replace("/releases/", "/releases/archives/");
            (vec![dl.url, archive], dl.sha256)
        };
        self.fetch("PHP", &urls, sha.as_deref(), &zip)?;
        self.unpack("PHP", &zip, &self.paths.php, &[])?;
        // Сертификаты для HTTPS из PHP (curl, file_get_contents) — в сборке PHP их нет.
        let ca = crate::genfiles::cacert_path(self.paths);
        if let Some(dir) = ca.parent() {
            let _ = fs::create_dir_all(dir);
        }
        self.step("PHP: сертификаты для HTTPS (cacert.pem)", None);
        let mut cb = |_: u64, _: Option<u64>| {};
        if let Err(e) = download("https://curl.se/ca/cacert.pem", &ca, None, &mut cb) {
            self.log.log(&format!(
                "предупреждение: cacert.pem не скачан, HTTPS из PHP может не работать ({e})"
            ));
        }
        Ok(())
    }

    fn install_mariadb(&self) -> Result<(), String> {
        let zip = self.paths.downloads.join("mariadb.zip");
        self.fetch("MariaDB", &mariadb_urls(self.cfg), None, &zip)?;
        // тесты и «sql-bench» из архива не нужны для работы, а их длинные пути только мешают на Windows
        self.unpack("MariaDB", &zip, &self.paths.mariadb, &["mysql-test", "sql-bench"])
    }

    fn install_pma(&self) -> Result<(), String> {
        let zip = self.paths.downloads.join("phpmyadmin.zip");
        let url = pma_url(self.cfg);
        // Контрольная сумма лежит рядом с архивом; если её нет — продолжаем без проверки.
        let sha = get_text(&format!("{url}.sha256"))
            .ok()
            .and_then(|t| t.split_whitespace().next().map(str::to_string));
        if sha.is_none() {
            self.log
                .log("phpMyAdmin: файл .sha256 недоступен, проверка контрольной суммы пропущена");
        }
        self.fetch("phpMyAdmin", &[url], sha.as_deref(), &zip)?;
        self.unpack("phpMyAdmin", &zip, &self.paths.pma, &[])
    }

    /// Ставит недостающее. Возвращает предупреждения (например, чего не хватает на Linux/macOS).
    pub fn install_all(&self) -> Result<Vec<String>, String> {
        fs::create_dir_all(&self.paths.downloads).map_err(|e| e.to_string())?;
        let mut notes = Vec::new();
        let bins = locate(self.paths);
        if bins.php_cgi.is_none() {
            if cfg!(windows) {
                self.install_php()?;
            } else {
                notes.push("PHP (php-cgi) не найден. Debian/Ubuntu: sudo apt install php-cgi php-mysql php-mbstring php-xml php-curl php-gd php-zip php-intl;  macOS: brew install php".into());
            }
        }
        if bins.mysqld.is_none() {
            if cfg!(windows) {
                self.install_mariadb()?;
            } else {
                notes.push("MariaDB не найдена. Debian/Ubuntu: sudo apt install mariadb-server (затем sudo systemctl disable --now mariadb, чтобы не занимать порт 3306);  macOS: brew install mariadb".into());
            }
        }
        if !pma_installed(self.paths) {
            self.install_pma()?;
        }
        self.step("Готово", Some(100));
        Ok(notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rxampp-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn make_zip(path: &Path, entries: &[(&str, &str)]) {
        let mut w = zip::ZipWriter::new(File::create(path).unwrap());
        for (n, c) in entries {
            w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(c.as_bytes()).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn strips_common_top_dir() {
        let d = tmpdir("strip");
        make_zip(
            &d.join("a.zip"),
            &[("pkg-1.0/index.php", "<?php"), ("pkg-1.0/lib/x.txt", "x")],
        );
        let n = extract_zip(&d.join("a.zip"), &d.join("out")).unwrap();
        assert_eq!(n, 2);
        assert!(d.join("out/index.php").is_file());
        assert!(d.join("out/lib/x.txt").is_file());
    }

    #[test]
    fn skips_listed_top_dirs() {
        let d = tmpdir("skip");
        make_zip(
            &d.join("a.zip"),
            &[
                ("maria-1/bin/mariadbd.exe", "MZ"),
                ("maria-1/mysql-test/suite/x.test", "t"),
                ("maria-1/SQL-Bench/b", "b"),
                ("maria-1/share/s.sql", "s"),
            ],
        );
        let n = extract_zip_skipping(&d.join("a.zip"), &d.join("out"), &["mysql-test", "sql-bench"]).unwrap();
        assert_eq!(n, 2);
        assert!(d.join("out/bin/mariadbd.exe").is_file());
        assert!(d.join("out/share/s.sql").is_file());
        assert!(!d.join("out/mysql-test").exists());
        assert!(!d.join("out/SQL-Bench").exists());
    }

    #[test]
    fn keeps_layout_without_common_dir() {
        let d = tmpdir("flat");
        make_zip(&d.join("a.zip"), &[("php-cgi.exe", "MZ"), ("ext/php_mysqli.dll", "MZ")]);
        extract_zip(&d.join("a.zip"), &d.join("out")).unwrap();
        assert!(d.join("out/php-cgi.exe").is_file());
        assert!(d.join("out/ext/php_mysqli.dll").is_file());
    }

    #[test]
    fn zip_slip_is_ignored() {
        let d = tmpdir("slip");
        make_zip(&d.join("a.zip"), &[("../evil.txt", "x"), ("ok.txt", "y")]);
        extract_zip(&d.join("a.zip"), &d.join("out")).unwrap();
        assert!(!d.join("evil.txt").exists());
        assert!(d.join("out/ok.txt").is_file());
    }

    #[test]
    fn php_release_selection() {
        let v: Value = serde_json::json!({
            "8.3": {"version": "8.3.9", "nts-vs16-x64": {"zip": {"path": "php-8.3.9-nts-Win32-vs16-x64.zip", "sha256": "aa"}}},
            "8.4": {"version": "8.4.2",
                    "ts-vs17-x64": {"zip": {"path": "php-8.4.2-Win32-vs17-x64.zip", "sha256": "bb"}},
                    "nts-vs17-x64": {"zip": {"path": "php-8.4.2-nts-Win32-vs17-x64.zip", "sha256": "cc"}},
                    "nts-vs17-x86": {"zip": {"path": "php-8.4.2-nts-Win32-vs17-x86.zip", "sha256": "dd"}}},
            "8.5": {"version": "8.5.0", "source": {"path": "php-8.5.0.tar.gz"}}
        });
        let dl = parse_php_releases(&v, "8.4").unwrap();
        assert_eq!(dl.version, "8.4.2");
        assert!(dl.url.ends_with("/php-8.4.2-nts-Win32-vs17-x64.zip"));
        assert_eq!(dl.sha256.as_deref(), Some("cc"));
        // запрошенной ветки нет (или в ней нет сборки) — берём самую новую, где сборка есть
        assert_eq!(parse_php_releases(&v, "7.4").unwrap().version, "8.4.2");
        assert_eq!(parse_php_releases(&v, "8.5").unwrap().version, "8.4.2");
    }

    #[test]
    fn urls() {
        let c = Config::default();
        assert!(mariadb_urls(&c)[0].ends_with("/mariadb-10.11.14/winx64-packages/mariadb-10.11.14-winx64.zip"));
        assert!(pma_url(&c).ends_with("/5.2.3/phpMyAdmin-5.2.3-all-languages.zip"));
    }
}
