#!/usr/bin/env python3
"""Minimal localhost HTTP/1.1 Range-capable static server for standalone web replay viewing."""
import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import mimetypes
from pathlib import Path
import re
from urllib.parse import unquote, urlsplit

MAX_RANGE_BYTES = 64 << 20
MIME_MAP = {
    ".html": "text/html; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".mjs": "text/javascript; charset=utf-8",
    ".wasm": "application/wasm",
    ".css": "text/css; charset=utf-8",
    ".json": "application/json",
    ".drp": "application/octet-stream",
    ".bin": "application/octet-stream",
    ".desc": "application/octet-stream",
    ".manifest": "application/octet-stream",
}


def resolve_under(root: Path, rel: str) -> Path | None:
    candidate = (root / rel.lstrip("/")).resolve()
    try:
        candidate.relative_to(root)
    except ValueError:
        return None
    return candidate if candidate.is_file() else None


class RangeHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def resolve_target(self, raw_path: str) -> Path | None:
        clean = unquote(urlsplit(raw_path).path)
        if clean in ("/", "/index.html"):
            return self.server.web_root / "index.html"
        if clean == "/client.js":
            return self.server.web_root / "client.js"
        if clean.startswith("/pkg/"):
            return resolve_under(self.server.pkg_dir, clean[len("/pkg/"):])
        if clean == "/replay.drp" and self.server.replay_file is not None:
            return self.server.replay_file
        if clean.startswith("/pack/") and self.server.pack_dir is not None:
            return resolve_under(self.server.pack_dir, clean[len("/pack/"):])
        return None

    def send_file(self, path: Path, head_only: bool) -> None:
        size = path.stat().st_size
        ctype = MIME_MAP.get(path.suffix.lower()) or mimetypes.guess_type(path.name)[0] or "application/octet-stream"
        range_hdr = self.headers.get("Range")
        if range_hdr:
            match = re.fullmatch(r"bytes=(\d{1,12})-(\d{1,12})", range_hdr.strip())
            if not match:
                self.send_error(416)
                return
            start, end = map(int, match.groups())
            length = end - start + 1
            if start > end or end >= size or not (0 < length <= MAX_RANGE_BYTES):
                self.send_error(416)
                return
            self.send_response(206)
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
            self.send_header("Content-Length", str(length))
            self.end_headers()
            if not head_only:
                with path.open("rb") as src:
                    self.connection.sendfile(src, start, length)
            return
        self.send_response(200)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(size))
        self.end_headers()
        if not head_only:
            with path.open("rb") as src:
                self.connection.sendfile(src, 0, size)

    def do_HEAD(self) -> None:
        target = self.resolve_target(self.path)
        if target is None or not target.is_file():
            self.send_error(404)
            return
        self.send_file(target, head_only=True)

    def do_GET(self) -> None:
        target = self.resolve_target(self.path)
        if target is None or not target.is_file():
            self.send_error(404)
            return
        self.send_file(target, head_only=False)


def main() -> None:
    repo = Path(__file__).resolve().parents[1]
    parser = argparse.ArgumentParser(description="Serve standalone gemdota2_web replay viewer with HTTP 206 Range support.")
    parser.add_argument("--pkg", type=Path, required=True, help="wasm-bindgen output directory containing gemdota2_web.js and .wasm")
    parser.add_argument("--replay", type=Path, help="optional .drp replay mounted at /replay.drp")
    parser.add_argument("--pack", type=Path, help="optional cooked web pack directory mounted at /pack/")
    parser.add_argument("--bind", default="127.0.0.1", help="bind host (default 127.0.0.1)")
    parser.add_argument("--port", type=int, default=8080, help="TCP port (default 8080)")
    args = parser.parse_args()

    server = ThreadingHTTPServer((args.bind, args.port), RangeHandler)
    server.web_root = (repo / "crates" / "gemdota2_web").resolve(strict=True)
    server.pkg_dir = args.pkg.resolve(strict=True)
    server.replay_file = args.replay.resolve(strict=True) if args.replay else None
    server.pack_dir = args.pack.resolve(strict=True) if args.pack else None

    url = f"http://{args.bind}:{args.port}/"
    query = []
    if server.replay_file is not None:
        query.append("replay=/replay.drp")
    if server.pack_dir is not None:
        query.append("pack=/pack")
    if query:
        url += "?" + "&".join(query)
    print(f"Serving standalone replay viewer at {url}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
