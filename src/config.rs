//! Настройки (`nexora.toml`) и расположение папок.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct Config {
    pub web: WebCfg,
    pub panel: PanelCfg,
    pub php: PhpCfg,
    pub mariadb: MariaCfg,
    pub phpmyadmin: PmaCfg,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct WebCfg {
    pub bind: String,
    pub port: u16,
    /// Если `port` занят или недоступен — пробуем этот (0 = не пробовать).
    pub fallback_port: u16,
    pub docroot: String,
    pub index: Vec<String>,
    pub directory_listing: bool,
    /// Эмуляция `.htaccess` с RewriteRule (WordPress, Laravel...): неизвестные URL -> index.php.
    pub front_controller: bool,
    pub workers: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PanelCfg {
    pub port: u16,
    pub open_browser: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PhpCfg {
    /// Ветка PHP для скачивания на Windows, например "8.4".
    pub branch: String,
    /// Свой URL zip-архива PHP (необязательно).
    pub url: String,
    pub timezone: String,
    pub memory_limit: String,
    pub upload_max: String,
    pub max_execution_time: u32,
    pub display_errors: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct MariaCfg {
    pub version: String,
    pub url: String,
    pub port: u16,
    pub bind: String,
    pub root_password: String,
    pub max_allowed_packet: String,
    pub innodb_buffer_pool_size: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PmaCfg {
    pub version: String,
    pub url: String,
    /// "config" — вход без пароля как в XAMPP; "cookie" — форма входа.
    pub auth: String,
}

impl Default for WebCfg {
    fn default() -> Self {
        WebCfg {
            bind: "127.0.0.1".into(),
            port: 80,
            fallback_port: 8080,
            docroot: "htdocs".into(),
            index: vec!["index.php".into(), "index.html".into(), "index.htm".into()],
            directory_listing: true,
            front_controller: true,
            workers: 32,
        }
    }
}
impl Default for PanelCfg {
    fn default() -> Self {
        PanelCfg {
            port: 8090,
            open_browser: true,
        }
    }
}
impl Default for PhpCfg {
    fn default() -> Self {
        PhpCfg {
            branch: "8.4".into(),
            url: String::new(),
            timezone: "UTC".into(),
            memory_limit: "512M".into(),
            upload_max: "128M".into(),
            max_execution_time: 120,
            display_errors: true,
        }
    }
}
impl Default for MariaCfg {
    fn default() -> Self {
        MariaCfg {
            version: "10.11.14".into(),
            url: String::new(),
            port: 3306,
            bind: "127.0.0.1".into(),
            root_password: String::new(),
            max_allowed_packet: "256M".into(),
            innodb_buffer_pool_size: "256M".into(),
        }
    }
}
impl Default for PmaCfg {
    fn default() -> Self {
        PmaCfg {
            version: "5.2.3".into(),
            url: String::new(),
            auth: "config".into(),
        }
    }
}

pub const DEFAULT_TOML: &str = r#"# Настройки nexora. Изменения применяются при следующем запуске.

[web]
bind = "127.0.0.1"        # "0.0.0.0" — открыть сайт для других компьютеров в сети (небезопасно!)
port = 80                 # порт сайта; если занят — пробуем fallback_port
fallback_port = 8080      # 0 — не пробовать запасной порт
docroot = "htdocs"        # папка сайтов (как htdocs в XAMPP)
index = ["index.php", "index.html", "index.htm"]
directory_listing = true  # показывать список файлов, если нет index-файла
front_controller = true   # WordPress/Laravel: красивые ссылки без mod_rewrite
workers = 32              # сколько запросов обрабатывается одновременно

[panel]
port = 8090               # адрес панели управления: http://localhost:8090
open_browser = true       # открывать панель в браузере при запуске

[php]
branch = "8.4"            # какую ветку PHP скачивать (Windows)
url = ""                  # свой zip-архив PHP, если нужен
timezone = "UTC"          # например "Europe/Warsaw"
memory_limit = "512M"
upload_max = "128M"       # upload_max_filesize и post_max_size
max_execution_time = 120
display_errors = true     # показывать ошибки PHP в браузере (для разработки)

[mariadb]
version = "10.11.14"      # версия MariaDB для скачивания (Windows)
url = ""
port = 3306
bind = "127.0.0.1"        # только этот компьютер
root_password = ""        # пароль, под которым nexora и phpMyAdmin входят в MariaDB (пусто, как в XAMPP).
                          # Сам пароль в базе НЕ меняется: сначала задайте его в MariaDB (см. README), потом впишите сюда
max_allowed_packet = "256M"   # нужно для импорта больших дампов
innodb_buffer_pool_size = "256M"

[phpmyadmin]
version = "5.2.3"
url = ""
auth = "config"           # "config" — вход без пароля; "cookie" — форма входа
"#;

impl Config {
    /// Читает `nexora.toml`; если файла нет — создаёт его со значениями по умолчанию.
    pub fn load(root: &Path) -> Result<Config, String> {
        let file = root.join("nexora.toml");
        if !file.exists() {
            fs::write(&file, DEFAULT_TOML).map_err(|e| format!("не удалось создать {}: {e}", file.display()))?;
            return Ok(Config::default());
        }
        let text = fs::read_to_string(&file).map_err(|e| format!("не удалось прочитать {}: {e}", file.display()))?;
        toml::from_str(&text).map_err(|e| format!("ошибка в {}:\n{e}", file.display()))
    }
}

/// Все папки проекта.
#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
    pub htdocs: PathBuf,
    pub php: PathBuf,
    pub mariadb: PathBuf,
    pub pma: PathBuf,
    pub data: PathBuf,
    pub logs: PathBuf,
    pub tmp: PathBuf,
    pub import: PathBuf,
    pub export: PathBuf,
    pub downloads: PathBuf,
}

impl Paths {
    pub fn new(root: &Path, cfg: &Config) -> Paths {
        let doc = Path::new(&cfg.web.docroot);
        Paths {
            root: root.to_path_buf(),
            htdocs: if doc.is_absolute() {
                doc.to_path_buf()
            } else {
                root.join(doc)
            },
            php: root.join("php"),
            mariadb: root.join("mariadb"),
            pma: root.join("phpmyadmin"),
            data: root.join("data"),
            logs: root.join("logs"),
            tmp: root.join("tmp"),
            import: root.join("import"),
            export: root.join("export"),
            downloads: root.join("downloads"),
        }
    }

    pub fn create_dirs(&self) -> io::Result<()> {
        for d in [&self.htdocs, &self.logs, &self.tmp, &self.import, &self.export] {
            fs::create_dir_all(d)?;
        }
        fs::create_dir_all(self.tmp.join("sessions"))?;
        fs::create_dir_all(self.tmp.join("pma"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_toml_matches_defaults() {
        let parsed: Config = toml::from_str(DEFAULT_TOML).expect("DEFAULT_TOML должен разбираться");
        let def = Config::default();
        assert_eq!(parsed.web.port, def.web.port);
        assert_eq!(parsed.web.index, def.web.index);
        assert_eq!(parsed.panel.port, def.panel.port);
        assert_eq!(parsed.php.branch, def.php.branch);
        assert_eq!(parsed.mariadb.version, def.mariadb.version);
        assert_eq!(parsed.mariadb.port, 3306);
        assert_eq!(parsed.phpmyadmin.auth, "config");
    }

    #[test]
    fn partial_config_uses_defaults() {
        let c: Config = toml::from_str("[web]\nport = 8000\n").unwrap();
        assert_eq!(c.web.port, 8000);
        assert_eq!(c.web.bind, "127.0.0.1");
        assert_eq!(c.mariadb.port, 3306);
    }
}
