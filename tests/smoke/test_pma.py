#!/usr/bin/env python3
"""Проверка phpMyAdmin в настоящем браузере: создать БД, импортировать .sql, SELECT, изменить строку, экспорт."""
import gzip, os, re, subprocess, sys, tempfile, time
from playwright.sync_api import sync_playwright

ROOT = os.environ["RX_ROOT"]
SP = os.environ.get("RX_TMP") or tempfile.mkdtemp(prefix="nexora-test-")
BASE = f"http://127.0.0.1:{os.environ.get('RX_PORT', '18080')}/phpmyadmin/"
DBPORT = os.environ.get("RX_DBPORT", "13306")
DB = "shopui"
passed, fails = 0, []


def check(name, cond, extra=""):
    global passed
    if cond:
        passed += 1
        print(f"  ok   {name}")
    else:
        fails.append(name)
        print(f"  FAIL {name}  {extra}")


def sql(q):
    r = subprocess.run(["mariadb", "--no-defaults", "-h127.0.0.1", f"-P{DBPORT}", "-uroot", "--protocol=tcp", "--default-character-set=utf8mb4", "-B", "-N", "-e", q],
                       capture_output=True, text=True)
    return r.stdout.strip() if r.returncode == 0 else "ERR: " + r.stderr.strip()


# файлы для импорта
dump = f"{SP}/dump.sql"
with open(dump, "w", encoding="utf-8") as f:
    f.write("CREATE TABLE products (id INT PRIMARY KEY AUTO_INCREMENT, name VARCHAR(100), price DECIMAL(8,2), added DATE) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;\n"
            "INSERT INTO products (name, price, added) VALUES ('Chleb', 4.50, '2026-11-01'), ('Mleko', 3.20, '2026-11-02'), ('Сыр', 18.90, '2026-11-03');\n")
big = f"{SP}/big.sql"
with open(big, "w", encoding="utf-8") as f:
    f.write("CREATE TABLE bigtable (id INT PRIMARY KEY AUTO_INCREMENT, payload VARCHAR(200)) ENGINE=InnoDB;\n")
    for i in range(300):
        vals = ",".join(f"('{'строка-%d-' % (i * 500 + j)}{'x' * 60}')" for j in range(500))
        f.write(f"INSERT INTO bigtable (payload) VALUES {vals};\n")
big_gz = f"{SP}/big2.sql.gz"
with gzip.open(big_gz, "wt", encoding="utf-8") as f:
    f.write("CREATE TABLE gz_table (id INT PRIMARY KEY, v VARCHAR(20));\nINSERT INTO gz_table VALUES (1,'one'),(2,'two');\n")
print(f"big.sql: {os.path.getsize(big)/1048576:.1f} МБ")

def set_sql(page, text):
    page.wait_for_selector("#sqlquery + .CodeMirror")
    page.evaluate("t => document.querySelector('#sqlquery + .CodeMirror').CodeMirror.setValue(t)", text)


sql(f"DROP DATABASE IF EXISTS {DB}")

with sync_playwright() as p:
    b = p.chromium.launch()
    ctx = b.new_context(viewport={"width": 1400, "height": 900}, accept_downloads=True)
    page = ctx.new_page()
    page.set_default_timeout(90000)
    errors = []
    page.on("pageerror", lambda e: errors.append(str(e)))
    page.on("dialog", lambda d: d.accept())  # phpMyAdmin спрашивает подтверждение перед DELETE

    print("── вход и главная страница")
    page.goto(BASE)
    page.wait_for_load_state("networkidle")
    check("phpMyAdmin открылся без формы входа (auth=config)", page.locator("#li_select_lang, #pma_navigation").count() > 0 and page.locator("input[name=pma_username]").count() == 0)
    txt = page.inner_text("body")
    check("видны версия MariaDB и сервер", "MariaDB" in txt and "127.0.0.1" in txt)
    check("нет сообщения о неработающем хранилище конфигурации", "configuration storage is not completely configured" not in txt)
    page.screenshot(path=f"{SP}/pma_home.png")

    print("── создать базу данных")
    page.goto(BASE + "index.php?route=/server/databases")
    page.wait_for_selector("#text_create_db")
    page.fill("#text_create_db", DB)
    page.click("#buttonGo")
    for _ in range(40):
        if DB in sql("SHOW DATABASES"):
            break
        time.sleep(0.5)
    check("база создана (видна на сервере)", DB in sql("SHOW DATABASES"), sql("SHOW DATABASES"))

    print("── импорт .sql через загрузку файла")
    page.goto(BASE + f"index.php?route=/database/import&db={DB}")
    page.wait_for_selector("#input_import_file")
    page.set_input_files("#input_import_file", dump)
    page.click("#buttonGo")
    page.wait_for_selector(".alert-success", timeout=60000)
    msg = page.inner_text(".alert-success")
    check("сообщение об успешном импорте", "success" in msg.lower() or "успеш" in msg.lower(), msg[:120])
    check("таблица и 3 строки появились", sql(f"SELECT COUNT(*) FROM {DB}.products") == "3", sql(f"SELECT COUNT(*) FROM {DB}.products"))
    check("кириллица в данных не испорчена", sql(f"SELECT name FROM {DB}.products WHERE id=3") == "Сыр")

    print("── SELECT в окне SQL")
    page.goto(BASE + f"index.php?route=/database/sql&db={DB}")
    set_sql(page, "SELECT name, price FROM products WHERE price > 4 ORDER BY price DESC")
    page.click("#button_submit_query")
    page.wait_for_selector("table.table_results", timeout=30000)
    rows = [r.inner_text().replace("\t", " ").split() for r in page.locator("table.table_results tbody tr").all()]
    flat = " ".join(" ".join(r) for r in rows)
    check("SELECT вернул 2 строки: Сыр, Chleb", "Сыр" in flat and "Chleb" in flat and "Mleko" not in flat, flat)
    page.screenshot(path=f"{SP}/pma_select.png")

    print("── изменить строку через форму Edit")
    page.goto(BASE + f"index.php?route=/sql&db={DB}&table=products&pos=0")
    page.wait_for_selector("table.table_results")
    row = page.locator("table.table_results tbody tr", has_text="Mleko").first
    row.locator("a:has-text('Edit'), a:has-text('Редакт'), a.edit_row_anchor").first.click()
    page.wait_for_selector("form#insertForm, form.insertRowTable, #insertForm")
    # поле price во второй колонке значений
    price = page.locator("tr:has(td:text-is('price')) input[type=text], tr:has(td:text-is('price')) textarea").first
    price.fill("3.99")
    page.locator("#buttonYes, input[type=submit][value='Go']").last.click()
    page.wait_for_selector(".alert-success", timeout=30000)
    check("изменённое значение сохранилось в БД", sql(f"SELECT price FROM {DB}.products WHERE name='Mleko'") == "3.99", sql(f"SELECT price FROM {DB}.products WHERE name='Mleko'"))

    print("── вставить и удалить строку (INSERT/DELETE через SQL-вкладку)")
    page.goto(BASE + f"index.php?route=/database/sql&db={DB}")
    set_sql(page, "INSERT INTO products (name, price, added) VALUES ('Masło', 7.10, '2026-11-05')")
    page.click("#button_submit_query")
    page.wait_for_selector(".alert-success", timeout=30000)
    check("INSERT выполнен", sql(f"SELECT COUNT(*) FROM {DB}.products WHERE name='Masło'") == "1")
    page.goto(BASE + f"index.php?route=/database/sql&db={DB}")
    set_sql(page, "DELETE FROM products WHERE name='Masło'")
    page.click("#button_submit_query")
    page.wait_for_selector(".alert-success", timeout=30000)
    check("DELETE выполнен", sql(f"SELECT COUNT(*) FROM {DB}.products WHERE name='Masło'") == "0")

    print("── импорт большого дампа и .sql.gz")
    page.goto(BASE + f"index.php?route=/database/import&db={DB}")
    page.wait_for_selector("#input_import_file")
    t0 = time.time()
    page.set_input_files("#input_import_file", big)
    page.click("#buttonGo")
    page.wait_for_selector(".alert-success", timeout=240000)
    dt = time.time() - t0
    n = sql(f"SELECT COUNT(*) FROM {DB}.bigtable")
    check(f"большой дамп ({os.path.getsize(big)/1048576:.1f} МБ): 150000 строк", n == "150000", n)
    print(f"       (импорт занял {dt:.1f} с)")
    page.goto(BASE + f"index.php?route=/database/import&db={DB}")
    page.wait_for_selector("#input_import_file")
    page.set_input_files("#input_import_file", big_gz)
    page.click("#buttonGo")
    page.wait_for_selector(".alert-success", timeout=60000)
    check("импорт .sql.gz (zlib)", sql(f"SELECT COUNT(*) FROM {DB}.gz_table") == "2", sql(f"SELECT COUNT(*) FROM {DB}.gz_table"))

    print("── экспорт")
    page.goto(BASE + f"index.php?route=/database/export&db={DB}")
    page.wait_for_selector("#buttonGo")
    with page.expect_download(timeout=120000) as dl:
        page.click("#buttonGo")
    path = dl.value.path()
    body = open(path, encoding="utf-8", errors="replace").read()
    check("экспорт SQL содержит CREATE TABLE и данные", "CREATE TABLE `products`" in body and "Mleko" in body and "3.99" in body, body[:200])

    print("── служебная база phpmyadmin (закладки, история)")
    check("pmadb создана", "phpmyadmin" in sql("SHOW DATABASES") and sql("SELECT COUNT(*) FROM information_schema.tables WHERE table_schema='phpmyadmin'") not in ("0", ""))
    check("ошибок JavaScript на страницах не было", not errors, errors[:3])
    b.close()

sql(f"DROP DATABASE IF EXISTS {DB}")
print(f"\nИтого: {passed} ok, {len(fails)} FAIL")
if fails:
    print("Провалены:", *fails, sep="\n  - ")
    sys.exit(1)
