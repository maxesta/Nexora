#!/usr/bin/env python3
"""Жизненный цикл nexora: панель (API и защита), остановка/запуск служб, подхват осиротевшей MariaDB,
занятые порты, плавное завершение по сигналам."""
import http.client, json, os, signal, socket, subprocess, sys, tempfile, time

SP = os.environ.get("RX_TMP") or tempfile.gettempdir()
ROOT = os.environ["RX_ROOT"]
BIN = os.path.abspath(os.environ.get("RX_BIN", "target/release/nexora"))
WEB = int(os.environ.get("RX_PORT", "18080"))
PANEL = int(os.environ.get("RX_PANEL_PORT", "18090"))
DB = int(os.environ.get("RX_DBPORT", "13306"))
ALT = WEB + 1  # запасной порт сайта в проверке «порт занят»
TOML = f"{ROOT}/nexora.toml"
LOG = f"{ROOT}/logs/nexora.log"
MYLOG = f"{ROOT}/logs/mysql_error.log"
passed, fails = 0, []


def check(name, cond, extra=""):
    global passed
    if cond:
        passed += 1
        print(f"  ok   {name}", flush=True)
    else:
        fails.append(name)
        print(f"  FAIL {name}  {extra}", flush=True)


def port_open(port):
    try:
        socket.create_connection(("127.0.0.1", port), timeout=0.5).close()
        return True
    except OSError:
        return False


def wait(cond, timeout=30.0, step=0.2):
    end = time.time() + timeout
    while time.time() < end:
        try:
            if cond():
                return True
        except Exception:
            pass
        time.sleep(step)
    return False


def panel(method, path, headers=None, host=None, port=PANEL):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    h = dict(headers or {})
    if host:
        h["Host"] = host
    c.request(method, path, headers=h)
    r = c.getresponse()
    body = r.read()
    c.close()
    return r.status, body


def api(what):
    return panel("POST", "/api/" + what, {"X-NEXORA": "1"})


def status():
    return json.loads(panel("GET", "/api/status")[1])


def sql(q):
    r = subprocess.run(["mariadb", "--no-defaults", "-h127.0.0.1", f"-P{DB}", "-uroot", "--protocol=tcp",
                        "--default-character-set=utf8mb4", "-B", "-N", "-e", q], capture_output=True, text=True)
    return r.stdout.strip() if r.returncode == 0 else "ERR: " + r.stderr.strip()


def size(path):
    try:
        return os.path.getsize(path)
    except OSError:
        return 0


def since(path, off):
    with open(path, "rb") as f:
        f.seek(off)
        return f.read().decode("utf-8", "replace")


def db_procs():
    out = subprocess.run(["pgrep", "-f", f"{ROOT}/config/my.ini"], capture_output=True, text=True).stdout.split()
    return sorted(int(x) for x in out if int(x) != os.getpid())


def rx_procs():
    out = subprocess.run(["pgrep", "-f", "nexora run --root"], capture_output=True, text=True).stdout.split()
    return [int(x) for x in out]


def start_rx():
    out = open(f"{SP}/life_rx.out", "ab")
    return subprocess.Popen([BIN, "run", "--root", ROOT, "--no-browser"], stdout=out, stderr=out, start_new_session=True)


def stop_rx(p, sig=signal.SIGTERM, timeout=45):
    p.send_signal(sig)
    try:
        return p.wait(timeout)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()
        return None


def listener(port):
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("127.0.0.1", port))
    s.listen(16)
    return s


def http_get(path="/", port=WEB):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    c.request("GET", path)
    r = c.getresponse()
    b = r.read()
    c.close()
    return r.status, b


orig_toml = open(TOML, encoding="utf-8").read()

# ── начинаем с чистого состояния
for pid in rx_procs():
    os.kill(pid, signal.SIGTERM)
wait(lambda: not rx_procs() and not db_procs(), 60)

try:
    print("── запуск с нуля")
    off_log, off_my = size(LOG), size(MYLOG)
    p = start_rx()
    check("порт сайта открылся", wait(lambda: port_open(WEB), 60))
    check("порт панели открылся", wait(lambda: port_open(PANEL), 10))
    check("порт MariaDB открылся", wait(lambda: port_open(DB), 60))
    st = status()
    check("статус: сайт и MariaDB работают", st["web"]["state"] == "running" and st["mysql"]["state"] == "running", str(st["web"]) + str(st["mysql"]))
    check("статус: версии PHP и MariaDB определены", bool(st["php"]["version"]) and bool(st["mariadb"]["version"]), str(st["php"]) + str(st["mariadb"]))
    check("статус: все компоненты установлены", st["php"]["installed"] and st["mariadb"]["installed"] and st["phpmyadmin"]["installed"])

    print("── защита панели")
    check("чужой Host (DNS rebinding) -> 403", panel("GET", "/api/status", host=f"evil.example:{PANEL}")[0] == 403)
    check("Host вида 127.0.0.1.evil.example -> 403", panel("GET", "/api/status", host=f"127.0.0.1.evil.example:{PANEL}")[0] == 403)
    check("Host localhost:порт допустим", panel("GET", "/api/status", host=f"localhost:{PANEL}")[0] == 200)
    check("POST без заголовка X-NEXORA -> 403", panel("POST", "/api/stop/all")[0] == 403)
    check("после этого всё продолжает работать", status()["web"]["state"] == "running" and port_open(WEB))
    check("неизвестное действие -> 404", api("fly/away")[0] == 404)
    s, b = panel("GET", "/")
    check("страница панели отдаётся", s == 200 and b"<html" in b.lower())
    check("неизвестный GET -> 404", panel("GET", "/nope")[0] == 404)

    print("── остановка и запуск сайта из панели")
    check("stop/web принят (202)", api("stop/web")[0] == 202)
    check("порт сайта закрылся", wait(lambda: not port_open(WEB), 15))
    check("статус: сайт остановлен", wait(lambda: status()["web"]["state"] == "stopped", 10))
    check("панель при этом отвечает", status()["mysql"]["state"] == "running")
    check("start/web принят (202)", api("start/web")[0] == 202)
    check("порт сайта открылся снова", wait(lambda: port_open(WEB), 20))
    s, b = http_get("/")
    check("стартовая страница отдаётся", s == 200 and len(b) > 500, f"{s} {len(b)}")

    print("── остановка и запуск MariaDB; данные сохраняются")
    sql("DROP DATABASE IF EXISTS lifecheck")
    sql("CREATE DATABASE lifecheck")
    sql("CREATE TABLE lifecheck.t (id INT PRIMARY KEY, v VARCHAR(40)) ENGINE=InnoDB")
    sql("INSERT INTO lifecheck.t VALUES (1,'до остановки')")
    off_log, off_my = size(LOG), size(MYLOG)
    check("stop/mysql принят", api("stop/mysql")[0] == 202)
    check("порт MariaDB закрылся", wait(lambda: not port_open(DB), 40))
    check("процесс mariadbd завершился", wait(lambda: not db_procs(), 20), str(db_procs()))
    check("в журнале: «MariaDB остановлена»", wait(lambda: "MariaDB остановлена" in since(LOG, off_log), 5))
    check("журнал MariaDB: Shutdown complete (штатное завершение)", "Shutdown complete" in since(MYLOG, off_my), since(MYLOG, off_my)[-300:])
    check("статус: MariaDB остановлена", status()["mysql"]["state"] == "stopped")
    check("сайт во время остановки БД продолжает работать", http_get("/")[0] == 200)
    check("start/mysql принят", api("start/mysql")[0] == 202)
    check("порт MariaDB открылся", wait(lambda: port_open(DB), 60))
    check("данные на месте после перезапуска", sql("SELECT v FROM lifecheck.t WHERE id=1") == "до остановки", sql("SELECT v FROM lifecheck.t WHERE id=1"))

    print("── «остановить всё» / «запустить всё»")
    api("stop/all")
    check("всё остановлено", wait(lambda: not port_open(WEB) and not port_open(DB), 45))
    api("start/all")
    check("всё запущено", wait(lambda: port_open(WEB) and port_open(DB), 60))
    check("статус после start/all", wait(lambda: status()["web"]["state"] == "running" and status()["mysql"]["state"] == "running", 10))

    print("── падение nexora (kill -9): MariaDB остаётся, новый запуск её подхватывает")
    before = db_procs()
    p.kill()
    p.wait()
    check("MariaDB пережила падение", port_open(DB) and db_procs() == before and len(before) >= 1, str(before))
    check("порт сайта закрылся", wait(lambda: not port_open(WEB), 5))
    off_log = size(LOG)
    p = start_rx()
    check("сайт поднялся", wait(lambda: port_open(WEB), 40))
    check("в журнале: подхвачена прежняя MariaDB", wait(lambda: "осталась от прошлого запуска" in since(LOG, off_log), 10), since(LOG, off_log)[-400:])
    check("второй процесс MariaDB не запускался", db_procs() == before, f"{before} -> {db_procs()}")
    check("статус: MariaDB работает", wait(lambda: status()["mysql"]["state"] == "running", 10))
    check("данные доступны", sql("SELECT v FROM lifecheck.t WHERE id=1") == "до остановки")
    api("stop/mysql")
    check("подхваченная MariaDB штатно остановлена из панели", wait(lambda: not port_open(DB), 40) and wait(lambda: not db_procs(), 20))
    api("start/mysql")
    check("и снова запускается", wait(lambda: port_open(DB), 60))

    print("── плавное завершение по Ctrl+C (SIGINT)")
    rc = stop_rx(p, signal.SIGINT)
    check("nexora завершился с кодом 0", rc == 0, str(rc))
    check("сайт, панель и MariaDB остановлены", not port_open(WEB) and not port_open(PANEL) and wait(lambda: not port_open(DB) and not db_procs(), 20))
    check("pid-файл MariaDB убран", not os.path.exists(f"{ROOT}/tmp/mysql.pid"))

    print("── порт сайта занят: запасной порт")
    open(TOML, "w", encoding="utf-8").write(orig_toml.replace("fallback_port = 0", f"fallback_port = {ALT}"))
    busy = listener(WEB)
    off_log = size(LOG)
    p = start_rx()
    check("сайт поднялся на запасном порту", wait(lambda: port_open(ALT), 60))
    check("в журнале объяснено, почему не основной порт", wait(lambda: f"использую {ALT}" in since(LOG, off_log), 5), since(LOG, off_log)[-300:])
    st = status()
    check("статус показывает порт и адрес", st["web"]["port"] == ALT and st["web"]["url"] == f"http://localhost:{ALT}/", str(st["web"]))
    check("страница на запасном порту отдаётся", http_get("/", ALT)[0] == 200)
    stop_rx(p)
    wait(lambda: not port_open(ALT) and not db_procs(), 30)

    print("── заняты оба порта сайта: понятная ошибка, остальное работает")
    busy2 = listener(ALT)
    off_log = size(LOG)
    p = start_rx()
    check("MariaDB и панель поднялись", wait(lambda: port_open(DB), 60) and port_open(PANEL))
    check("в журнале: не удалось занять порт сайта", wait(lambda: "не удалось занять порт сайта" in since(LOG, off_log), 10), since(LOG, off_log)[-300:])
    check("статус: сайт остановлен, MariaDB работает", status()["web"]["state"] == "stopped" and status()["mysql"]["state"] == "running")
    busy.close()
    busy2.close()
    check("после освобождения порта start/web работает", api("start/web")[0] == 202 and wait(lambda: port_open(WEB), 20))
    stop_rx(p)
    wait(lambda: not port_open(WEB) and not db_procs(), 30)
    open(TOML, "w", encoding="utf-8").write(orig_toml)

    print("── порт MariaDB занят чужой программой")
    check("перед проверкой pid-файла MariaDB нет", not os.path.exists(f"{ROOT}/tmp/mysql.pid"))
    foreign = listener(DB)
    off_log = size(LOG)
    p = start_rx()
    check("сайт поднялся несмотря на это", wait(lambda: port_open(WEB), 40))
    check("в журнале: порт занят другой программой", wait(lambda: "занят другой программой" in since(LOG, off_log), 10), since(LOG, off_log)[-300:])
    check("статус: MariaDB НЕ считается нашей", status()["mysql"]["state"] == "stopped", str(status()["mysql"]))
    check("чужой процесс не тронут (порт всё ещё слушает)", port_open(DB) and not db_procs())
    api("stop/mysql")
    time.sleep(1)
    check("stop/mysql ничего не делает с чужим портом", port_open(DB))
    foreign.close()
    check("после освобождения порта start/mysql работает", api("start/mysql")[0] == 202 and wait(lambda: port_open(DB) and bool(db_procs()), 60))

    print("── плавное завершение по SIGTERM")
    rc = stop_rx(p, signal.SIGTERM)
    check("nexora завершился с кодом 0", rc == 0, str(rc))
    check("всё остановлено", wait(lambda: not port_open(WEB) and not port_open(DB) and not db_procs(), 20))
finally:
    open(TOML, "w", encoding="utf-8").write(orig_toml)
    for pid in rx_procs():
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass

print(f"\nИтого: {passed} ok, {len(fails)} FAIL")
if fails:
    print("Провалены:", *fails, sep="\n  - ")
    sys.exit(1)
