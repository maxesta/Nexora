# Проверки (smoke-тесты)

Это сценарии, которыми проверялась работа nexora «как настоящего XAMPP». Они не входят в `cargo test`:
им нужны установленные компоненты, клиент `mariadb` в PATH и Python 3 (для `test_pma.py` ещё Playwright).
Все сценарии работают только с `127.0.0.1` и нестандартными портами (18080 / 18090 / 13306).

```bash
cargo build --release
mkdir /tmp/rx-test && cp tests/smoke/nexora.test.toml /tmp/rx-test/nexora.toml
target/release/nexora install --root /tmp/rx-test            # скачать phpMyAdmin (на Windows — ещё PHP и MariaDB)

# 1) жизненный цикл: панель, остановка/запуск служб, падение и подхват MariaDB, занятые порты, Ctrl+C
#    (сам запускает и останавливает nexora — перед этим убедитесь, что он не запущен)
RX_ROOT=/tmp/rx-test RX_BIN=target/release/nexora python3 tests/smoke/test_life.py

# 2) остальные проверки идут на запущенный nexora
target/release/nexora run --root /tmp/rx-test --no-browser &
RX_ROOT=/tmp/rx-test python3 tests/smoke/test_http.py        # PHP, CGI, загрузки, сессии, mysqli/PDO, безопасность
RX_N=24 python3 tests/smoke/burst.py                         # 24 одновременных соединения должны ответить все
pip install playwright && playwright install chromium
RX_ROOT=/tmp/rx-test python3 tests/smoke/test_pma.py         # phpMyAdmin в настоящем браузере: создать БД, импорт, SELECT, правка, экспорт
```

Переменные: `RX_ROOT` (папка nexora), `RX_PORT`, `RX_PANEL_PORT`, `RX_DBPORT`, `RX_BIN`, `RX_TMP`.
Скрипты рассчитаны на Linux/macOS; на Windows они не запускались.
