#!/usr/bin/env python3
"""Интеграционные проверки веб-сервера rxampp (только стандартная библиотека Python)."""
import hashlib, http.client, json, os, socket, subprocess, sys, threading, time

ROOT = os.environ["RX_ROOT"]
HOST, PORT = "127.0.0.1", int(os.environ.get("RX_PORT", "18080"))
HT = os.path.join(ROOT, "htdocs")
passed, fails = 0, []


def check(name, cond, extra=""):
    global passed
    if cond:
        passed += 1
        print(f"  ok   {name}")
    else:
        fails.append(name)
        print(f"  FAIL {name}  {extra}")


def req(method, path, headers=None, body=None, timeout=60, **kw):
    c = http.client.HTTPConnection(HOST, PORT, timeout=timeout)
    c.request(method, path, body=body, headers=headers or {}, **kw)
    r = c.getresponse()
    data = r.read()
    hdrs = r.getheaders()
    c.close()
    return r.status, {k.lower(): v for k, v in hdrs}, data, hdrs


def w(rel, content, binary=False):
    p = os.path.join(HT, rel)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "wb" if binary else "w", encoding=None if binary else "utf-8") as f:
        f.write(content)


def J(data):
    return json.loads(data.decode("utf-8"))


# ───────────── файлы для проверок ─────────────
w("t.php", r"""<?php
header('X-Custom: yes');
if (isset($_GET['status'])) { http_response_code((int)$_GET['status']); }
if (isset($_GET['redirect'])) { header('Location: /target'); exit; }
if (isset($_GET['cookies'])) { setcookie('a', '1'); setcookie('b', '2'); }
echo json_encode([
 'method'=>$_SERVER['REQUEST_METHOD'], 'query'=>$_SERVER['QUERY_STRING'], 'get'=>$_GET, 'post'=>$_POST,
 'path_info'=>$_SERVER['PATH_INFO'] ?? null, 'script_name'=>$_SERVER['SCRIPT_NAME'], 'request_uri'=>$_SERVER['REQUEST_URI'],
 'php_self'=>$_SERVER['PHP_SELF'], 'doc_root'=>$_SERVER['DOCUMENT_ROOT'], 'script_filename'=>$_SERVER['SCRIPT_FILENAME'],
 'host'=>$_SERVER['HTTP_HOST'], 'xtest'=>$_SERVER['HTTP_X_TEST'] ?? null, 'cookie'=>$_COOKIE,
 'ctype'=>$_SERVER['CONTENT_TYPE'] ?? null, 'clen'=>$_SERVER['CONTENT_LENGTH'] ?? null,
 'input_len'=>strlen(file_get_contents('php://input')), 'remote'=>$_SERVER['REMOTE_ADDR'],
 'files'=>array_map(fn($f)=>['name'=>$f['name'],'size'=>$f['size'],'md5'=>$f['tmp_name']?md5_file($f['tmp_name']):null,'err'=>$f['error']], $_FILES),
 'auth'=>$_SERVER['HTTP_AUTHORIZATION'] ?? null, 'cwd'=>getcwd(), 'server_port'=>$_SERVER['SERVER_PORT'],
 'server_name'=>$_SERVER['SERVER_NAME'], 'db_port_env'=>getenv('RXAMPP_DB_PORT'),
], JSON_UNESCAPED_UNICODE);
""")
w("db.php", r"""<?php
mysqli_report(MYSQLI_REPORT_ERROR | MYSQLI_REPORT_STRICT);
$port = (int) getenv('RXAMPP_DB_PORT');
$out = [];
$c = new mysqli('127.0.0.1', 'root', '', '', $port);
$out['tcp'] = $c->server_info;
$c2 = new mysqli('localhost', 'root', '');          // через сокет (mysqli.default_socket)
$out['localhost'] = $c2->server_info;
$c->query('CREATE DATABASE IF NOT EXISTS shop CHARACTER SET utf8mb4');
$c->select_db('shop');
$c->query('DROP TABLE IF EXISTS items');
$c->query('CREATE TABLE items (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(100) NOT NULL, price DECIMAL(8,2)) ENGINE=InnoDB');
$st = $c->prepare('INSERT INTO items (name, price) VALUES (?, ?)');
foreach ([['Яблоко',1.5],['Груша',2.25],['Śliwka',3]] as [$n,$p]) { $st->bind_param('sd',$n,$p); $st->execute(); }
$c->query("UPDATE items SET price = price * 2 WHERE name = 'Груша'");
$c->query("DELETE FROM items WHERE name = 'Śliwka'");
$out['select'] = $c->query('SELECT id,name,price FROM items ORDER BY id')->fetch_all(MYSQLI_ASSOC);
$pdo = new PDO("mysql:host=127.0.0.1;port=$port;dbname=shop;charset=utf8mb4", 'root', '', [PDO::ATTR_ERRMODE=>PDO::ERRMODE_EXCEPTION]);
$out['pdo_count'] = (int) $pdo->query('SELECT COUNT(*) c FROM items')->fetch(PDO::FETCH_ASSOC)['c'];
echo json_encode($out, JSON_UNESCAPED_UNICODE);
""")
w("session.php", "<?php session_start(); $_SESSION['n'] = ($_SESSION['n'] ?? 0) + 1; echo $_SESSION['n'];")
w("ping.php", "<?php echo 'pong';")
w("loop.php", "<?php echo file_get_contents('http://127.0.0.1:%d/ping.php');" % PORT)
w("slow.php", "<?php for ($i = 0; $i < 30; $i++) { echo str_repeat('x', 8000); flush(); sleep(1); }")
w("big.php", "<?php header('Content-Type: application/octet-stream'); for ($i = 0; $i < 50; $i++) { echo str_repeat('A', 1024*1024); }")
w("fatal.php", "<?php\nundefined_function_xyz();\n")
w("hello.txt", "Привет, мир\n")
w("style.css", "body{color:red}")
w("ünï cødé.txt", "unicode name")
w("files/a.txt", "a")
w("files/<i onmouseover=1>x.txt", "x")
w("blog/.htaccess", "# BEGIN WordPress\n<IfModule mod_rewrite.c>\nRewriteEngine On\nRewriteBase /blog/\nRewriteRule ^index\\.php$ - [L]\nRewriteCond %{REQUEST_FILENAME} !-f\nRewriteCond %{REQUEST_FILENAME} !-d\nRewriteRule . /blog/index.php [L]\n</IfModule>\n# END WordPress\n")
w("blog/index.php", "<?php echo 'FC:' . $_SERVER['REQUEST_URI'] . '|' . $_SERVER['SCRIPT_NAME'];")
w("blog/real.txt", "real file")
w("private/.htaccess", "Require all denied\n")
w("private/secret.txt", "nope")
w("sub/index.html", "<h1>sub index</h1>")
w("sub/page.php", "<?php echo 'sub page ' . basename(getcwd());")

print("── статические файлы")
s, h, d, _ = req("GET", "/hello.txt")
check("GET txt 200 + UTF-8 тело", s == 200 and d.decode() == "Привет, мир\n")
check("Content-Type text/plain; charset=utf-8", h.get("content-type") == "text/plain; charset=utf-8", h.get("content-type"))
check("Content-Length у статики", h.get("content-length") == str(len("Привет, мир\n".encode())), h.get("content-length"))
lm = h.get("last-modified")
check("есть Last-Modified", bool(lm))
s, h, d, _ = req("GET", "/hello.txt", {"If-Modified-Since": lm})
check("условный GET -> 304 без тела", s == 304 and d == b"", f"{s} {len(d)}")
s, h, d, _ = req("HEAD", "/hello.txt")
check("HEAD: 200, заголовки, пустое тело", s == 200 and d == b"" and "content-length" in h)
s, h, d, _ = req("GET", "/style.css")
check("css -> text/css", h.get("content-type", "").startswith("text/css"))
s, h, d, _ = req("GET", "/%C3%BCn%C3%AF%20c%C3%B8d%C3%A9.txt")
check("имя файла с юникодом и пробелом", s == 200 and d == b"unicode name", s)
s, h, d, _ = req("POST", "/hello.txt", body=b"x=1")
check("POST к статике -> 405", s == 405, s)
s, h, d, _ = req("GET", "/sub")
check("папка без / -> 301 на /sub/", s == 301 and h["location"] == "/sub/", (s, h.get("location")))
s, h, d, _ = req("GET", "/sub/")
check("index.html в папке", s == 200 and b"sub index" in d)
s, h, d, _ = req("GET", "/sub/page.php")
check("php в подпапке: cwd = папка скрипта", s == 200 and d == b"sub page sub", d)
s, h, d, _ = req("GET", "/files/")
check("список файлов", s == 200 and b"a.txt" in d)
check("имена в списке экранируются (нет XSS)", b"<i onmouseover" not in d and b"&lt;i onmouseover=1&gt;x.txt" in d, d[-300:])
s, h, d, _ = req("GET", "/private/secret.txt")
check(".htaccess «Require all denied» -> 403", s == 403, s)
for p, code in [("/../../etc/passwd", 400), ("/%2e%2e/%2e%2e/etc/passwd", 400), ("/t.php::$DATA", 400),
                ("/.git/config", 403), ("/.env", 403), ("/hello.txt.", 400), ("/a%5c..%5cb", 400), ("/%00", 400), ("/nope.html", 404)]:
    s, *_ = req("GET", p)
    check(f"безопасность {p} -> {code}", s == code, s)

print("── PHP через CGI")
s, h, d, _ = req("GET", "/t.php/extra/path?x=1&y=%D0%B0&arr[]=1&arr[]=2", {"X-Test": "hello", "Cookie": "sid=abc; theme=dark", "Authorization": "Bearer tok"})
j = J(d)
check("200 и JSON", s == 200 and j["method"] == "GET")
check("QUERY_STRING / $_GET (в т.ч. юникод и массивы)", j["query"] == "x=1&y=%D0%B0&arr[]=1&arr[]=2" and j["get"] == {"x": "1", "y": "а", "arr": ["1", "2"]}, j["get"])
check("PATH_INFO", j["path_info"] == "/extra/path", j["path_info"])
check("SCRIPT_NAME", j["script_name"] == "/t.php", j["script_name"])
check("REQUEST_URI — исходный", j["request_uri"].startswith("/t.php/extra/path?x=1"), j["request_uri"])
check("HTTP-заголовки в $_SERVER (X-Test)", j["xtest"] == "hello")
check("Cookie -> $_COOKIE", j["cookie"] == {"sid": "abc", "theme": "dark"}, j["cookie"])
check("Authorization доходит до PHP", j["auth"] == "Bearer tok")
check("HTTP_HOST / SERVER_PORT / SERVER_NAME", j["host"] == f"{HOST}:{PORT}" and j["server_port"] == str(PORT) and j["server_name"] == HOST, (j["host"], j["server_port"], j["server_name"]))
check("DOCUMENT_ROOT / SCRIPT_FILENAME", j["doc_root"] == HT and j["script_filename"] == os.path.join(HT, "t.php"), (j["doc_root"], j["script_filename"]))
check("cwd = папка скрипта", j["cwd"] == HT, j["cwd"])
check("REMOTE_ADDR", j["remote"] == "127.0.0.1")
check("переменная RXAMPP_DB_PORT", j["db_port_env"] == os.environ.get("RX_DBPORT", "13306"), j["db_port_env"])
check("заголовок X-Custom из PHP", h.get("x-custom") == "yes")

s, h, d, _ = req("POST", "/t.php", {"Content-Type": "application/x-www-form-urlencoded"}, "name=%D0%98%D0%B2%D0%B0%D0%BD&n=5")
j = J(d)
check("POST form -> $_POST", j["post"] == {"name": "Иван", "n": "5"} and j["clen"] == "33", (j["post"], j["clen"]))
body = json.dumps({"a": 1}).encode()
s, h, d, _ = req("POST", "/t.php", {"Content-Type": "application/json"}, body)
j = J(d)
check("POST json -> php://input", j["input_len"] == len(body) and j["ctype"] == "application/json")
s, h, d, _ = req("PUT", "/t.php", {"Content-Type": "text/plain"}, b"put-body")
check("PUT с телом", J(d)["method"] == "PUT" and J(d)["input_len"] == 8)
s, h, d, _ = req("DELETE", "/t.php")
check("DELETE", J(d)["method"] == "DELETE")
s, h, d, _ = req("GET", "/t.php?status=404")
check("http_response_code(404)", s == 404, s)
s, h, d, _ = req("GET", "/t.php?redirect=1")
check("Location без Status -> 302", s == 302 and h.get("location") == "/target", (s, h.get("location")))
s, h, d, raw = req("GET", "/t.php?cookies=1")
cookies = [v for k, v in raw if k.lower() == "set-cookie"]
check("несколько Set-Cookie сохраняются", len(cookies) == 2 and cookies[0].startswith("a=1") and cookies[1].startswith("b=2"), cookies)
s, h, d, _ = req("GET", "/fatal.php")
check("фатальная ошибка PHP видна в браузере (display_errors)", b"undefined_function_xyz" in d, d[:200])

print("── загрузка файлов и большие тела")
blob = os.urandom(30 * 1024 * 1024)
md5 = hashlib.md5(blob).hexdigest()
bnd = "----rxamppBoundary"
mp = (f"--{bnd}\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nпривет\r\n--{bnd}\r\n"
      f"Content-Disposition: form-data; name=\"file\"; filename=\"big.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n").encode() + blob + f"\r\n--{bnd}--\r\n".encode()
t0 = time.time()
s, h, d, _ = req("POST", "/t.php", {"Content-Type": f"multipart/form-data; boundary={bnd}"}, mp, timeout=120)
j = J(d)
check("multipart 30 МБ: $_FILES размер и md5", s == 200 and j["files"]["file"]["size"] == len(blob) and j["files"]["file"]["md5"] == md5 and j["files"]["file"]["err"] == 0, j.get("files"))
check("multipart: текстовое поле", j["post"] == {"note": "привет"}, j["post"])
print(f"       ({len(mp)/1048576:.0f} МБ за {time.time()-t0:.2f} с)")


def gen(data, n=65536):
    for i in range(0, len(data), n):
        yield data[i:i + n]


s, h, d, _ = req("POST", "/t.php", {"Content-Type": "application/octet-stream", "Transfer-Encoding": "chunked"}, gen(blob), timeout=120, encode_chunked=True)
j = J(d)
check("chunked-тело 30 МБ целиком доходит до PHP", s == 200 and j["input_len"] == len(blob), j.get("input_len"))
leftovers = [f for f in os.listdir(os.path.join(ROOT, "tmp")) if f.startswith("body_")]
check("временные файлы запросов удаляются", leftovers == [], leftovers)

print("── потоковая отдача, отмена, параллельность")
t0 = time.time()
c = http.client.HTTPConnection(HOST, PORT, timeout=60)
c.request("GET", "/big.php")
r = c.getresponse()
n = 0
while True:
    chunk = r.read(1 << 20)
    if not chunk:
        break
    n += len(chunk)
c.close()
check("50 МБ потоком от PHP", n == 50 * 1024 * 1024, n)
print(f"       ({time.time()-t0:.2f} с)")

s_ = socket.create_connection((HOST, PORT))
s_.sendall(f"GET /slow.php HTTP/1.1\r\nHost: {HOST}\r\n\r\n".encode())
s_.settimeout(5)
got = s_.recv(2000)
s_.close()
time.sleep(3)
alive = subprocess.run(["pgrep", "-f", "php-cgi.*-c"], capture_output=True, text=True).stdout.split()
check("клиент ушёл -> процесс php-cgi завершён", got and alive == [], alive)

results = []


def worker():
    try:
        s, h, d, _ = req("GET", "/t.php?x=1")
        results.append(s)
    except Exception as e:
        results.append(str(e))


ths = [threading.Thread(target=worker) for _ in range(40)]
t0 = time.time()
[t.start() for t in ths]
[t.join() for t in ths]
check("40 параллельных запросов -> все 200", results == [200] * 40, results)
print(f"       ({time.time()-t0:.2f} с)")
s, h, d, _ = req("GET", "/loop.php")
check("PHP обращается к этому же серверу (как WordPress loopback)", s == 200 and d == b"pong", (s, d))
t0 = time.time()
for _ in range(30):
    req("GET", "/ping.php")
print(f"       (среднее на запрос PHP: {(time.time()-t0)/30*1000:.0f} мс)")

print("── сессии")
c = http.client.HTTPConnection(HOST, PORT)
c.request("GET", "/session.php")
r = c.getresponse(); first = r.read(); ck = r.getheader("Set-Cookie").split(";")[0]
c.request("GET", "/session.php", headers={"Cookie": ck})
second = c.getresponse().read()
check("сессия сохраняется между запросами", first == b"1" and second == b"2", (first, second))
c.close()

print("── «красивые ссылки» (WordPress-подобный .htaccess)")
s, h, d, _ = req("GET", "/blog/hello-world/?p=1")
check("несуществующий URL -> blog/index.php", s == 200 and d == b"FC:/blog/hello-world/?p=1|/blog/index.php", d)
s, h, d, _ = req("GET", "/blog/real.txt")
check("реальный файл отдаётся как есть", d == b"real file")
s, h, d, _ = req("GET", "/blog/")
check("/blog/ -> index.php", d.startswith(b"FC:/blog/"), d)
s, h, d, _ = req("GET", "/nothing/here")
check("вне такого каталога — обычный 404", s == 404, s)

print("── база данных из PHP: создать, вставить, изменить, удалить, SELECT")
s, h, d, _ = req("GET", "/db.php")
if s != 200:
    print(d.decode(errors="replace")[:800])
j = J(d) if s == 200 else {}
check("mysqli по TCP 127.0.0.1", s == 200 and "MariaDB" in j.get("tcp", ""), j.get("tcp"))
check("mysqli через localhost (сокет)", "MariaDB" in j.get("localhost", ""), j.get("localhost"))
rows = [(r["name"], r["price"]) for r in j.get("select", [])]
check("INSERT/UPDATE/DELETE/SELECT и юникод", rows == [("Яблоко", "1.50"), ("Груша", "4.50")], rows)
check("PDO mysql", j.get("pdo_count") == 2, j.get("pdo_count"))

print(f"\nИтого: {passed} ok, {len(fails)} FAIL")
if fails:
    print("Провалены:", *fails, sep="\n  - ")
    sys.exit(1)
