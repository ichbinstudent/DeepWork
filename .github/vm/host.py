#!/usr/bin/env python3
"""Temporary: drive a test machine. host.py serve | run TIMEOUT < script | shot NAME | key a-b c | type TEXT | click X Y [right|double] | qmp JSON | start | wait SECONDS"""
import base64, http.server, json, os, socket, subprocess, sys, time

W = os.environ.get("VMDIR", "/vm")


def qmp(*cmds):
    s = socket.socket(socket.AF_UNIX); s.settimeout(60); s.connect(f"{W}/qmp"); f = s.makefile("rw")
    f.readline(); out = []
    for c in [{"execute": "qmp_capabilities"}, *cmds]:
        f.write(json.dumps(c) + "\n"); f.flush()
        while True:
            r = json.loads(f.readline())
            if "return" in r or "error" in r: break
        out.append(r)
    s.close(); return out[1:]


def shot(name):
    p = f"{W}/out/{name}.png"
    r = qmp({"execute": "screendump", "arguments": {"filename": p, "format": "png"}})
    subprocess.run(["sudo", "chmod", "a+r", p]); return r


def keys(combo):
    ks = [{"type": "qcode", "data": k} for k in combo.split("-")]
    qmp({"execute": "send-key", "arguments": {"keys": ks}}); time.sleep(0.05)


NAMES = {" ": "spc", "-": "minus", "=": "equal", "[": "bracket_left", "]": "bracket_right", "\\": "backslash", ";": "semicolon", "'": "apostrophe", ",": "comma", ".": "dot", "/": "slash", "`": "grave_accent", "\n": "ret"}
SHIFT = dict(zip('!@#$%^&*()_+{}|:"<>?~', "1234567890-=[]\\;',./`"))


def typed(text):
    for ch in text:
        base = SHIFT.get(ch, ch.lower()); up = ch in SHIFT or ch.isupper()
        keys(("shift-" if up else "") + NAMES.get(base, base))


def click(x, y, how="left"):
    w, h = (int(v) for v in open(f"{W}/size").read().split())
    pos = [{"type": "abs", "data": {"axis": a, "value": int(v * 32767 / m)}} for a, v, m in (("x", x, w), ("y", y, h))]
    ev = lambda e: qmp({"execute": "input-send-event", "arguments": {"events": e}})
    ev(pos); time.sleep(0.15)
    button = "right" if how == "right" else "left"
    for _ in range(2 if how == "double" else 0 if how == "move" else 1):
        for down in (True, False):
            ev([{"type": "btn", "data": {"button": button, "down": down}}]); time.sleep(0.06)


class Handler(http.server.BaseHTTPRequestHandler):
    """The machine asks for a job, and sends what came of it."""
    def do_GET(self):
        if self.path.startswith("/files/"):
            p = f"{W}/files/{os.path.basename(self.path)}"
            if not os.path.exists(p): return self.answer(404, b"")
            self.send_response(200); self.send_header("Content-Length", str(os.path.getsize(p))); self.end_headers()
            with open(p, "rb") as f:
                while chunk := f.read(1 << 20): self.wfile.write(chunk)
            return
        open(f"{W}/seen", "w").write(str(time.time()))
        try:
            os.rename(f"{W}/job", f"{W}/job.taken"); data = open(f"{W}/job.taken", "rb").read()
        except FileNotFoundError: return self.answer(204, b"")
        self.answer(200, data)

    def do_POST(self):
        data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path.startswith("/files/"): open(f"{W}/out/{os.path.basename(self.path)}", "wb").write(data)
        else:
            open(f"{W}/result.tmp", "wb").write(data); os.rename(f"{W}/result.tmp", f"{W}/result")
        self.answer(200, b"")

    def answer(self, code, data):
        self.send_response(code); self.send_header("Content-Length", str(len(data))); self.end_headers(); self.wfile.write(data)

    def log_message(self, *a): pass


def run(script, timeout):
    for f in ("result", "job"):
        if os.path.exists(f"{W}/{f}"): os.remove(f"{W}/{f}")
    open(f"{W}/job.tmp", "w").write(script); os.rename(f"{W}/job.tmp", f"{W}/job"); end = time.time() + timeout
    while time.time() < end:
        if os.path.exists(f"{W}/result"):
            sys.stdout.write(open(f"{W}/result", encoding="utf-8", errors="replace").read()); return
        time.sleep(0.2)
    print(f"[no answer within {timeout} s; taken: {not os.path.exists(f'{W}/job')}]")


def wait(seconds):
    """Until the machine asks for jobs again (after now)."""
    t0 = time.time()
    while time.time() - t0 < seconds:
        try:
            if float(open(f"{W}/seen").read() or 0) > t0: print(f"[up after {time.time() - t0:.0f} s]"); return
        except (FileNotFoundError, ValueError): pass
        time.sleep(1)
    print(f"[not up after {seconds} s]")


cmd, *a = sys.argv[1:]
if cmd == "serve": http.server.ThreadingHTTPServer(("127.0.0.1", 8000), Handler).serve_forever()
elif cmd == "run": run(sys.stdin.read(), int(a[0]) if a else 60)
elif cmd == "shot": print(*[r for r in shot(a[0]) if "error" in r] or "")
elif cmd == "key": [keys(k) for k in a]
elif cmd == "type": typed(a[0])
elif cmd == "click": click(int(a[0]), int(a[1]), *a[2:])
elif cmd == "qmp": print(json.dumps(qmp(*[json.loads(x) for x in a])))
elif cmd == "wait": wait(int(a[0]))
