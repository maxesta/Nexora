//! Генерация php.ini, my.ini, config.inc.php (phpMyAdmin) и стартовой страницы.

use crate::config::{Config, Paths};
use crate::util::{fwd, random_string};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn write_if_changed(path: &Path, content: &str) -> io::Result<bool> {
    if fs::read_to_string(path).map(|c| c == content).unwrap_or(false) {
        return Ok(false);
    }
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    fs::write(path, content)?;
    Ok(true)
}

/// Сгенерированные настройки лежат в `config/` и не пропадают при переустановке компонентов.
pub fn php_ini_path(paths: &Paths) -> PathBuf {
    paths.root.join("config").join("php.ini")
}
pub fn my_ini_path(paths: &Paths) -> PathBuf {
    paths.root.join("config").join("my.ini")
}
pub fn mysql_socket(paths: &Paths) -> PathBuf {
    let p = paths.tmp.join("mysql.sock");
    if p.to_string_lossy().len() <= 100 {
        return p;
    }
    // Путь к сокету Unix ограничен ~108 байтами — для длинных путей кладём сокет во временную папку ОС.
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    paths.root.hash(&mut h);
    std::env::temp_dir().join(format!("rxampp-{:x}.sock", h.finish()))
}
pub fn cacert_path(paths: &Paths) -> PathBuf {
    paths.php.join("extras").join("ssl").join("cacert.pem")
}

/// Расширения, которые включаем на Windows (если соответствующая DLL есть в сборке PHP).
const WIN_EXTENSIONS: &[&str] = &[
    "bz2",
    "curl",
    "exif",
    "fileinfo",
    "gd",
    "gettext",
    "intl",
    "mbstring",
    "mysqli",
    "openssl",
    "pdo_mysql",
    "pdo_sqlite",
    "soap",
    "sockets",
    "sodium",
    "sqlite3",
    "zip",
];

pub fn php_ini(paths: &Paths, cfg: &Config) -> String {
    php_ini_for(paths, cfg, cfg!(windows))
}

pub fn php_ini_for(paths: &Paths, cfg: &Config, windows: bool) -> String {
    let p = &cfg.php;
    let disp = if p.display_errors { "On" } else { "Off" };
    let mut ext = String::new();
    if windows {
        let ext_dir = paths.php.join("ext");
        ext.push_str(&format!("extension_dir = \"{}\"\n", fwd(&ext_dir)));
        for name in WIN_EXTENSIONS {
            if ext_dir.join(format!("php_{name}.dll")).is_file() {
                ext.push_str(&format!("extension={name}\n"));
            }
        }
        let ca = cacert_path(paths);
        if ca.is_file() {
            ext.push_str(&format!("curl.cainfo = \"{0}\"\nopenssl.cafile = \"{0}\"\n", fwd(&ca)));
        }
    }
    let sock = if windows {
        String::new()
    } else {
        fwd(&mysql_socket(paths))
    };
    let mut s = format!(
        "; Создано rxampp и перезаписывается при каждом запуске.\n\
         ; Свои настройки пишите в файл php-user.ini рядом с rxampp.toml — он добавляется в конец.\n\
         [PHP]\n\
         engine = On\n\
         short_open_tag = Off\n\
         precision = 14\n\
         output_buffering = 4096\n\
         zlib.output_compression = Off\n\
         implicit_flush = Off\n\
         max_execution_time = {met}\n\
         max_input_time = 120\n\
         memory_limit = {mem}\n\
         error_reporting = E_ALL\n\
         display_errors = {disp}\n\
         display_startup_errors = {disp}\n\
         log_errors = On\n\
         error_log = \"{errlog}\"\n\
         html_errors = On\n\
         variables_order = \"GPCS\"\n\
         request_order = \"GP\"\n\
         register_argc_argv = Off\n\
         post_max_size = {up}\n\
         upload_max_filesize = {up}\n\
         max_file_uploads = 50\n\
         file_uploads = On\n\
         upload_tmp_dir = \"{tmp}\"\n\
         sys_temp_dir = \"{tmp}\"\n\
         allow_url_fopen = On\n\
         allow_url_include = Off\n\
         default_charset = \"UTF-8\"\n\
         default_socket_timeout = 60\n\
         enable_dl = Off\n\
         cgi.force_redirect = 0\n\
         cgi.fix_pathinfo = 1\n\
         {ext}\n\
         [Date]\n\
         date.timezone = \"{tz}\"\n\n\
         [Session]\n\
         session.save_handler = files\n\
         session.save_path = \"{sessions}\"\n\
         session.use_cookies = 1\n\
         session.gc_maxlifetime = 1440\n\n\
         [mysqlnd]\n\
         mysqlnd.collect_statistics = On\n\n\
         [mysqli]\n\
         mysqli.allow_persistent = On\n\
         mysqli.max_persistent = -1\n\
         mysqli.max_links = -1\n\
         mysqli.default_port = {port}\n\
         mysqli.default_socket = {sock}\n\
         mysqli.reconnect = Off\n\n\
         [Pdo_mysql]\n\
         pdo_mysql.default_socket = {sock}\n",
        met = p.max_execution_time,
        mem = p.memory_limit,
        errlog = fwd(&paths.logs.join("php_error.log")),
        up = p.upload_max,
        tmp = fwd(&paths.tmp),
        tz = p.timezone,
        sessions = fwd(&paths.tmp.join("sessions")),
        port = cfg.mariadb.port,
    );
    if let Ok(user) = fs::read_to_string(paths.root.join("php-user.ini")) {
        s.push_str("\n; ── php-user.ini ──\n");
        s.push_str(&user);
        s.push('\n');
    }
    s
}

pub fn my_ini(paths: &Paths, cfg: &Config) -> String {
    my_ini_for(paths, cfg, cfg!(windows))
}

pub fn my_ini_for(paths: &Paths, cfg: &Config, windows: bool) -> String {
    let m = &cfg.mariadb;
    let mut s = String::from("# Создано rxampp и перезаписывается при каждом запуске.\n");
    s.push_str("# Свои настройки: файл my-user.cnf рядом с rxampp.toml (подключается через !include).\n\n");
    s.push_str(&format!("[client]\nport={}\ndefault-character-set=utf8mb4\n", m.port));
    if !windows {
        s.push_str(&format!("socket={}\n", fwd(&mysql_socket(paths))));
    }
    s.push_str("\n[mysqld]\n");
    if windows {
        s.push_str(&format!("basedir={}\n", fwd(&paths.mariadb)));
    }
    s.push_str(&format!(
        "datadir={datadir}\n\
         tmpdir={tmp}\n\
         port={port}\n\
         bind-address={bind}\n\
         pid-file={pid}\n\
         log_error={err}\n\
         character-set-server=utf8mb4\n\
         collation-server=utf8mb4_general_ci\n\
         sql_mode=NO_ENGINE_SUBSTITUTION\n\
         max_allowed_packet={pkt}\n\
         innodb_buffer_pool_size={pool}\n\
         # быстрее импорт больших дампов (риск потери последней секунды только при сбое ОС)\n\
         innodb_flush_log_at_trx_commit=2\n",
        datadir = fwd(&paths.data),
        tmp = fwd(&paths.tmp),
        port = m.port,
        bind = m.bind,
        pid = fwd(&paths.tmp.join("mysql.pid")),
        err = fwd(&paths.logs.join("mysql_error.log")),
        pkt = m.max_allowed_packet,
        pool = m.innodb_buffer_pool_size,
    ));
    if !windows {
        s.push_str(&format!("socket={}\n", fwd(&mysql_socket(paths))));
    }
    s.push_str("\n[mysqldump]\nmax_allowed_packet=256M\n");
    let user = paths.root.join("my-user.cnf");
    if user.is_file() {
        s.push_str(&format!("\n!include {}\n", fwd(&user)));
    }
    s
}

/// Строка PHP в одинарных кавычках.
pub fn php_quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Секрет для cookie-входа phpMyAdmin (ровно 32 символа), хранится между запусками.
pub fn pma_secret(paths: &Paths) -> String {
    let f = paths.tmp.join("blowfish_secret.txt");
    if let Ok(s) = fs::read_to_string(&f) {
        let s = s.trim().to_string();
        if s.len() == 32 {
            return s;
        }
    }
    let s = random_string(32);
    let _ = fs::write(&f, &s);
    s
}

pub fn pma_config(paths: &Paths, cfg: &Config, secret: &str, pmadb: bool) -> String {
    // Без пароля и на всех интерфейсах вход "config" опасен — тогда принудительно форма входа.
    let loopback = crate::util::is_loopback(&cfg.web.bind);
    let auth = if cfg.phpmyadmin.auth == "cookie" || !loopback {
        "cookie"
    } else {
        "config"
    };
    let mut s = format!(
        "<?php\n\
         /* Создано rxampp и перезаписывается при каждом запуске. */\n\
         $cfg['blowfish_secret'] = '{secret}';\n\
         $i = 0;\n\
         $i++;\n\
         $cfg['Servers'][$i]['auth_type'] = '{auth}';\n\
         $cfg['Servers'][$i]['host'] = '127.0.0.1';\n\
         $cfg['Servers'][$i]['port'] = '{port}';\n\
         $cfg['Servers'][$i]['user'] = 'root';\n\
         $cfg['Servers'][$i]['password'] = {pw};\n\
         $cfg['Servers'][$i]['AllowNoPassword'] = {allow_empty};\n\
         $cfg['Servers'][$i]['compress'] = false;\n",
        port = cfg.mariadb.port,
        pw = php_quote(&cfg.mariadb.root_password),
        // за пределами этого компьютера вход без пароля не разрешаем
        allow_empty = loopback,
    );
    if pmadb {
        s.push_str("$cfg['Servers'][$i]['pmadb'] = 'phpmyadmin';\n");
        for (key, table) in [
            ("bookmarktable", "bookmark"),
            ("relation", "relation"),
            ("table_info", "table_info"),
            ("table_coords", "table_coords"),
            ("pdf_pages", "pdf_pages"),
            ("column_info", "column_info"),
            ("history", "history"),
            ("table_uiprefs", "table_uiprefs"),
            ("tracking", "tracking"),
            ("userconfig", "userconfig"),
            ("recent", "recent"),
            ("favorite", "favorite"),
            ("users", "users"),
            ("usergroups", "usergroups"),
            ("navigationhiding", "navigationhiding"),
            ("savedsearches", "savedsearches"),
            ("central_columns", "central_columns"),
            ("designer_settings", "designer_settings"),
            ("export_templates", "export_templates"),
        ] {
            s.push_str(&format!("$cfg['Servers'][$i]['{key}'] = 'pma__{table}';\n"));
        }
    }
    s.push_str(&format!(
        "$cfg['UploadDir'] = '{}';\n\
         $cfg['SaveDir'] = '{}';\n\
         $cfg['TempDir'] = '{}';\n\
         $cfg['ExecTimeLimit'] = 0;\n\
         $cfg['VersionCheck'] = false;\n",
        fwd(&paths.import),
        fwd(&paths.export),
        fwd(&paths.tmp.join("pma")),
    ));
    s
}

const DASHBOARD: &str = include_str!("dashboard.php");

/// Создаёт стартовую страницу, только если папка сайтов пуста.
pub fn write_dashboard_if_empty(paths: &Paths) -> io::Result<()> {
    let empty = fs::read_dir(&paths.htdocs)?
        .flatten()
        .all(|e| e.file_name().to_string_lossy().starts_with('.'));
    if empty {
        fs::write(paths.htdocs.join("index.php"), DASHBOARD)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> (Paths, Config) {
        let cfg = Config::default();
        (Paths::new(Path::new("/tmp/rx test"), &cfg), cfg)
    }

    #[test]
    fn php_ini_has_core_settings() {
        let (p, c) = paths();
        let ini = php_ini(&p, &c);
        assert!(ini.contains("cgi.force_redirect = 0"));
        assert!(ini.contains("upload_max_filesize = 128M"));
        assert!(ini.contains("error_log = \"/tmp/rx test/logs/php_error.log\""));
        assert!(ini.contains("mysqli.default_port = 3306"));
    }

    #[test]
    fn my_ini_has_core_settings() {
        let (p, c) = paths();
        let ini = my_ini(&p, &c);
        assert!(ini.contains("bind-address=127.0.0.1"));
        assert!(ini.contains("max_allowed_packet=256M"));
        assert!(ini.contains("datadir=/tmp/rx test/data"));
    }

    #[test]
    fn windows_php_ini_loads_only_existing_extensions() {
        let dir = std::env::temp_dir().join(format!("rxampp-ini-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cfg = Config::default();
        let p = Paths::new(&dir, &cfg);
        fs::create_dir_all(p.php.join("ext")).unwrap();
        for f in ["php_mysqli.dll", "php_mbstring.dll", "php_curl.dll"] {
            fs::write(p.php.join("ext").join(f), "MZ").unwrap();
        }
        fs::create_dir_all(cacert_path(&p).parent().unwrap()).unwrap();
        fs::write(cacert_path(&p), "x").unwrap();
        let ini = php_ini_for(&p, &cfg, true);
        assert!(ini.contains(&format!("extension_dir = \"{}\"", fwd(&p.php.join("ext")))));
        for e in ["mysqli", "mbstring", "curl"] {
            assert!(ini.contains(&format!("extension={e}\n")), "нет extension={e}");
        }
        assert!(
            !ini.contains("extension=intl"),
            "нельзя подключать расширение, которого нет на диске"
        );
        assert!(ini.contains("curl.cainfo = "));
        assert!(ini.contains("mysqli.default_socket = \n"), "на Windows сокета нет");
        let linux = php_ini_for(&p, &cfg, false);
        assert!(!linux.contains("extension_dir"));
        assert!(linux.contains("mysqli.default_socket = ") && !linux.contains("mysqli.default_socket = \n"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_my_ini_has_basedir_and_no_socket() {
        let (p, c) = paths();
        let win = my_ini_for(&p, &c, true);
        assert!(win.contains("basedir="));
        assert!(!win.contains("socket="));
        let unix = my_ini_for(&p, &c, false);
        assert!(!unix.contains("basedir="));
        assert_eq!(unix.matches("socket=").count(), 2, "сокет нужен и клиенту, и серверу");
    }

    #[test]
    fn pma_config_quotes_and_auth() {
        let (p, mut c) = paths();
        c.mariadb.root_password = "it's\\x".into();
        let cfg = pma_config(&p, &c, &"a".repeat(32), true);
        assert!(cfg.contains("['password'] = 'it\\'s\\\\x';"));
        assert!(cfg.contains("['auth_type'] = 'config'"));
        assert!(cfg.contains("pma__bookmark"));
        assert!(cfg.contains("['AllowNoPassword'] = true;"));
        c.web.bind = "0.0.0.0".into();
        let open = pma_config(&p, &c, &"a".repeat(32), false);
        assert!(open.contains("['auth_type'] = 'cookie'"));
        assert!(
            open.contains("['AllowNoPassword'] = false;"),
            "по сети вход без пароля запрещён"
        );
    }
}
