"""Run the WebAudio path in a new, silent headless Chromium profile.

Build the two probe examples first. Run under the resource wrapper.
Temporary files are served on loopback and deleted when Chromium exits.
"""
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "tools"))
import browser



def target_directory():
    """Where the examples are: AUDIO_TARGET, or where cargo has just built them. A relative CARGO_TARGET_DIR is one of the checkout."""
    named = os.environ.get("AUDIO_TARGET")
    return Path(named).resolve() if named else (ROOT / (os.environ.get("CARGO_TARGET_DIR") or "target")).resolve()


TARGET = target_directory()
HANG_GUARD = 600  # seconds: a busy host may take long, and only a page that hangs takes longer


class Pipe:
    def __init__(self, upstream, downstream):
        self.request = upstream
        self.response = downstream
        self.pending = b""
        self.next_id = 0
        self.deadline = time.monotonic() + HANG_GUARD

    def call(self, method, session=None, **params):
        self.next_id += 1
        msg = dict(id=self.next_id, method=method, params=params)
        if session:
            msg["sessionId"] = session
        os.write(self.request, json.dumps(msg).encode() + b"\0")
        while time.monotonic() < self.deadline:
            if b"\0" not in self.pending:
                if not select.select([self.response], [], [], 2)[0]:
                    continue
                chunk = os.read(self.response, 65536)
                if not chunk:
                    raise RuntimeError("Chromium closed the test pipe")
                self.pending += chunk
                continue
            message, self.pending = self.pending.split(b"\0", 1)
            answer = json.loads(message)
            if answer.get("id") == self.next_id:
                if "error" in answer:
                    raise RuntimeError(answer["error"])
                return answer["result"]
        raise TimeoutError(method)


def exercise(pipe, url):
    target = pipe.call("Target.createTarget", url="about:blank")["targetId"]
    session = pipe.call("Target.attachToTarget", targetId=target, flatten=True)["sessionId"]

    pipe.call("Page.enable",session)
    pipe.call("Page.navigate",session,url=url)

    def wait(predicate):
        script = """new Promise((resolve,reject) => {
            const id=setInterval(() => {
                const r=window.result;
                if (r && (r.error || (PREDICATE))) {clearInterval(id);resolve(r);}
            },20);
            setTimeout(()=>{clearInterval(id);reject(JSON.stringify(window.result));},300000);
        })""".replace("PREDICATE", predicate)
        try:
            response = pipe.call("Runtime.evaluate",session,expression=script,awaitPromise=True,returnByValue=True)
        except RuntimeError as error:
            if "Execution context was destroyed" not in str(error):
                raise
            response = pipe.call("Runtime.evaluate",session,expression=script,awaitPromise=True,returnByValue=True)
        if "exceptionDetails" in response:
            raise RuntimeError(response["exceptionDetails"])
        value = response["result"]["value"]
        if value.get("error"):
            raise RuntimeError(value)
        return value

    def gesture():
        for kind in ("mousePressed","mouseReleased"):
            pipe.call("Input.dispatchMouseEvent",session,type=kind,x=36,y=16,button="left",clickCount=1)

    initial = wait("r.ready")
    assert initial["starts"] == 0 and initial["gestures"] == 0, initial
    gesture()
    wait("r.failures === 1")
    gesture()
    result = wait("r.done")
    print(json.dumps(result,sort_keys=True),flush=True)
    assert result["starts"] == 2 and result["gestures"] == 2
    assert result["failures"] == 1 and result["decode"]["clips"] == 32
    assert result["peak"] > 0 and result["missed"] == 0 and result["pcm"] <= 256 << 10
    names = [stretch["name"] for stretch in result["stretches"]]
    assert names == ["steady", "uneven", "frozen", "thawed", "returned"]
    generations = [stretch["metrics"]["generation"] for stretch in result["stretches"]]
    assert generations[-1] > generations[-2] == generations[0], generations
    for stretch in result["stretches"]:
        assert stretch["metrics"]["quantum"] > 0
        assert stretch["starved"] <= stretch["excused"], stretch


def run(tmp):
    binder = shutil.which("wasm-bindgen") or Path.home()/".cargo/bin/wasm-bindgen"
    subprocess.run([binder, TARGET/"wasm32-unknown-unknown/release/examples/browser_probe.wasm",
                    "--target","web","--out-dir", tmp],check=True)
    subprocess.run([TARGET/"release/examples/probe_media",tmp/"media"],check=True)
    paths = {"index.html":HERE/"index.html",
             "device.js":HERE.parent/"device.js","worklet.js":HERE.parent/"worklet.js",
             "browser_probe.js":tmp/"browser_probe.js","browser_probe_bg.wasm":tmp/"browser_probe_bg.wasm"}
    paths.update({"media/"+p.name:p for p in (tmp/"media").iterdir()})

    class Files(BaseHTTPRequestHandler):
        def log_message(self,*_args):
            pass

        def do_GET(self):
            path = paths.get(self.path[1:])
            if path is None:
                return self.send_error(404)
            mime = {".wasm":"application/wasm",".js":"application/javascript",
                    ".html":"text/html"}.get(path.suffix,"application/octet-stream")
            self.send_response(200)
            self.send_header("Content-Type",mime)
            self.send_header("Content-Length",str(path.stat().st_size))
            self.send_header("Cross-Origin-Resource-Policy","same-origin")
            self.end_headers()
            self.wfile.write(path.read_bytes())

    with ThreadingHTTPServer(("127.0.0.1",0),Files) as server:
        thread = threading.Thread(target=server.serve_forever,daemon=True)
        thread.start()
        flags = ("--disable-gpu","--disable-dev-shm-usage","--mute-audio","--disable-background-networking",
                 "--autoplay-policy=user-gesture-required")
        try:
            with browser.Browser(tmp,"about:blank",flags) as chromium:
                pipe = Pipe(chromium.commands.fileno(),chromium.answers.fileno())
                exercise(pipe,f"http://127.0.0.1:{server.server_port}/index.html")
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    with browser.profile("audio_probe") as directory:
        run(directory)
