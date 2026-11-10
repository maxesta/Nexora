<?php
// Стартовая страница nexora. Можно удалить или заменить своим index.php.
if (isset($_GET['phpinfo'])) {
    phpinfo();
    exit;
}

$dbPort = (int) (getenv('NEXORA_DB_PORT') ?: 3306);
$dbOk = false;
$dbInfo = '';
if (function_exists('mysqli_connect')) {
    mysqli_report(MYSQLI_REPORT_OFF);
    $c = @mysqli_connect('127.0.0.1', 'root', '', '', $dbPort);
    if ($c) {
        $dbOk = true;
        $dbInfo = 'MariaDB ' . mysqli_get_server_info($c);
        mysqli_close($c);
    } elseif (mysqli_connect_errno() === 1045) {
        $dbOk = true;
        $dbInfo = 'сервер работает (root защищён паролем)';
    } else {
        $dbInfo = mysqli_connect_error();
    }
} else {
    $dbInfo = 'расширение mysqli не включено';
}

$projects = [];
foreach (scandir(__DIR__) as $f) {
    if ($f[0] !== '.' && is_dir(__DIR__ . '/' . $f)) {
        $projects[] = $f;
    }
}
$exts = ['mysqli', 'mbstring', 'curl', 'gd', 'zip', 'intl', 'openssl', 'json', 'xml'];
$h = fn($s) => htmlspecialchars((string) $s, ENT_QUOTES, 'UTF-8');
?>
<!doctype html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>nexora — работает</title>
<style>
  :root { color-scheme: light dark; --bg:#f6f7f9; --card:#fff; --fg:#1d2330; --mut:#667085; --ok:#12a150; --bad:#d92d20; --acc:#c2410c; --line:#e4e7ec; }
  @media (prefers-color-scheme: dark) { :root { --bg:#14171d; --card:#1c2029; --fg:#e8eaf0; --mut:#98a2b3; --line:#2a3040; } }
  body { margin:0; background:var(--bg); color:var(--fg); font:16px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif; }
  main { max-width:860px; margin:0 auto; padding:40px 20px 60px; }
  h1 { margin:0 0 4px; font-size:30px; } h1 span { color:var(--acc); }
  .sub { color:var(--mut); margin:0 0 28px; }
  .grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(240px,1fr)); gap:14px; }
  .card { background:var(--card); border:1px solid var(--line); border-radius:12px; padding:16px 18px; }
  .card h2 { margin:0 0 6px; font-size:13px; letter-spacing:.06em; text-transform:uppercase; color:var(--mut); font-weight:600; }
  .big { font-size:20px; font-weight:600; } .ok { color:var(--ok); } .bad { color:var(--bad); }
  .links { display:flex; flex-wrap:wrap; gap:10px; margin:26px 0; }
  .links a { background:var(--acc); color:#fff; text-decoration:none; padding:10px 16px; border-radius:9px; font-weight:600; }
  .links a.alt { background:transparent; color:var(--fg); border:1px solid var(--line); }
  ul { margin:6px 0 0; padding-left:20px; } li { margin:2px 0; } a { color:var(--acc); }
  code { background:var(--line); padding:1px 6px; border-radius:5px; font-size:.9em; }
  .exts span { display:inline-block; margin:2px 6px 2px 0; padding:1px 8px; border-radius:99px; font-size:13px; border:1px solid var(--line); }
</style>
</head>
<body>
<main>
  <h1>r<span>xampp</span> работает</h1>
  <p class="sub">Локальный сервер на Rust: веб-сервер + PHP + MariaDB + phpMyAdmin.</p>

  <div class="grid">
    <div class="card"><h2>PHP</h2><div class="big ok">PHP <?= $h(PHP_VERSION) ?></div><div class="sub" style="margin:0"><?= $h(PHP_SAPI) ?></div></div>
    <div class="card"><h2>MariaDB</h2><div class="big <?= $dbOk ? 'ok' : 'bad' ?>"><?= $dbOk ? 'Работает' : 'Не отвечает' ?></div><div class="sub" style="margin:0"><?= $h($dbInfo) ?> · порт <?= $dbPort ?></div></div>
    <div class="card"><h2>Папка сайтов</h2><div class="big" style="font-size:15px;word-break:break-all"><?= $h(__DIR__) ?></div></div>
  </div>

  <div class="links">
    <a href="/phpmyadmin/">phpMyAdmin</a>
    <a class="alt" href="/?phpinfo=1">phpinfo()</a>
  </div>

  <div class="grid">
    <div class="card">
      <h2>Ваши проекты</h2>
      <?php if ($projects): ?>
        <ul><?php foreach ($projects as $p): ?><li><a href="/<?= $h(rawurlencode($p)) ?>/"><?= $h($p) ?></a></li><?php endforeach; ?></ul>
      <?php else: ?>
        <div class="sub" style="margin:0">Пока пусто. Создайте папку, например <code>mysite</code>, и положите туда <code>index.php</code>.</div>
      <?php endif; ?>
    </div>
    <div class="card">
      <h2>Расширения PHP</h2>
      <div class="exts"><?php foreach ($exts as $e): $on = extension_loaded($e); ?><span class="<?= $on ? 'ok' : 'bad' ?>"><?= $on ? '✓' : '✗' ?> <?= $h($e) ?></span><?php endforeach; ?></div>
      <div class="sub" style="margin:10px 0 0">Подключение к БД: хост <code>127.0.0.1</code>, пользователь <code>root</code>, пароль пустой.</div>
    </div>
  </div>
</main>
</body>
</html>
