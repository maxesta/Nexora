#!/usr/bin/env python3
"""Одновременно открывает N keep-alive соединений и шлёт по запросу в каждом. Считает ответившие за T секунд."""
import os, socket, sys, threading, time

PORT = int(os.environ.get("RX_PORT", "18080"))
N = int(os.environ.get("RX_N", "16"))
T = float(os.environ.get("RX_T", "4"))
PATH = os.environ.get("RX_PATH", "/phpmyadmin/themes/dot.gif")

barrier = threading.Barrier(N)
res = [None] * N

def one(i):
    try:
        barrier.wait()
        s = socket.create_connection(("127.0.0.1", PORT), timeout=T)
        s.sendall(f"GET {PATH} HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nConnection: keep-alive\r\n\r\n".encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            d = s.recv(65536)
            if not d:
                break
            buf += d
        res[i] = buf.split(b"\r\n", 1)[0].decode(errors="replace")
        # соединение остаётся открытым (как у браузера) до конца теста
        hold.wait()
        s.close()
    except Exception as e:
        res[i] = "ERR " + type(e).__name__
        try: hold.wait()
        except Exception: pass

hold = threading.Event()
ts = [threading.Thread(target=one, args=(i,)) for i in range(N)]
for t in ts: t.start()
time.sleep(T + 0.8)
ok = sum(1 for r in res if r and r.startswith("HTTP/1.1 200"))
print(f"burst N={N}: ответили {ok}, не ответили {N - ok}  {sorted(set(str(r) for r in res if not (r and r.startswith('HTTP/1.1 200'))))}")
hold.set()
for t in ts: t.join()
sys.exit(0 if ok == N else 4)
