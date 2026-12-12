"""Run a single localhost-only Chromium load of the three measured pack tiers."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import subprocess
import tempfile
import threading


PAGE = b"""<!doctype html><title>Asset delivery</title>
<script>
async function report(value) {
    await fetch('/report', {method:'POST', body:JSON.stringify(value)});
}
async function run() {
    const results=[];
    for (const tier of TIERS) {
        const worker=new Worker('worker.js');
        try {
            const result=await new Promise((resolve,reject)=>{
                worker.onmessage=e=>e.data.error ? reject(new Error(e.data.error)) : resolve(e.data);
                worker.onerror=e=>reject(new Error(e.message));
                worker.postMessage(tier);
            });
            results.push(result);
        } finally { worker.terminate(); }
    }
    await report({results});
}
run().catch(e=>report({error:String(e)}));
</script>"""


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    disable_nagle_algorithm = True

    def log_message(self, *_args):
        pass

    def send(self, data, content_type):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/":
            self.send(PAGE.replace(b"TIERS", self.server.tiers), "text/html")
            return
        if self.path == "/worker.js":
            self.send(Path(__file__).with_name("worker.js").read_bytes(), "text/javascript")
            return
        if self.path in ("/web_load.js", "/web_load_bg.wasm"):
            kind = "application/wasm" if self.path.endswith(".wasm") else "text/javascript"
            self.send((self.server.root / self.path[1:]).read_bytes(), kind)
            return
        if not re.fullmatch(r"/(bc|astc|etc2)-(boot|match)\.(pin|gd2)", self.path):
            self.send_error(404)
            return
        path = self.server.root / self.path[1:]
        if self.path.endswith(".pin"):
            self.send(path.read_bytes(), "application/octet-stream")
            return
        span = re.fullmatch(r"bytes=(\d{1,12})-(\d{1,12})", self.headers.get('Range', ''))
        size = path.stat().st_size
        if not span:
            self.send_error(416)
            return
        start, end = map(int, span.groups())
        length = end - start + 1
        if not 0 < length <= 64 << 20 or end >= size:
            self.send_error(416)
            return
        self.send_response(206)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Content-Length", str(length))
        self.end_headers()
        with path.open("rb") as source:
            self.connection.sendfile(source, start, length)

    def do_POST(self):
        if self.path != "/report" or self.headers.get("Origin") != self.server.origin:
            self.send_error(403)
            return
        length = int(self.headers.get("Content-Length", 0))
        if not 0 < length < 8192:
            self.send_error(413)
            return
        self.server.result = json.loads(self.rfile.read(length))
        self.send(b"ok", "text/plain")
        self.server.complete.set()


def measure(root, tier):
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server, tempfile.TemporaryDirectory(dir=root) as profile:
        server.root = root
        server.tiers = json.dumps(["bc", "etc2", "astc"] if tier=="all" else [tier]).encode()
        server.origin = f"http://127.0.0.1:{server.server_port}"
        server.complete = threading.Event()
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        command = ["chromium", "--headless", "--disable-gpu", "--no-first-run",
                   "--disable-background-networking", "--disable-extensions",
                   "--disable-dev-shm-usage", f"--user-data-dir={profile}", server.origin]
        with (root / "browser.log").open("wb") as log, subprocess.Popen(command, stdout=log, stderr=log) as browser:
            try:
                if not server.complete.wait(240):
                    raise TimeoutError(f"Chromium did not complete, see {log.name}")
            finally:
                browser.terminate()
                try:
                    browser.wait(10)
                except subprocess.TimeoutExpired:
                    browser.kill()
                    browser.wait()
                server.shutdown()
                thread.join()
        result = server.result
        if "error" in result:
            raise RuntimeError(result["error"])
        print(json.dumps(result, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("tier",choices=["bc","etc2","astc","all"],default="all",nargs="?")
    args=parser.parse_args()
    measure(args.root.resolve(strict=True),args.tier)
