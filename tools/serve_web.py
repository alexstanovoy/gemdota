#!/usr/bin/env python3
"""Minimal localhost HTTP/1.1 static server for gemdota2_web and unified Pack v13 CAS stores."""
import argparse
import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import mimetypes
from pathlib import Path
from urllib.parse import unquote, urlsplit

from pack_cache import in_use

MIME_MAP = {
    ".html": "text/html; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".mjs": "text/javascript; charset=utf-8",
    ".wasm": "application/wasm",
    ".css": "text/css; charset=utf-8",
    ".json": "application/json",
    ".drp": "application/octet-stream",
    ".gd2m": "application/octet-stream",
    ".gd2b": "application/octet-stream",
}


def resolve_under(root: Path, rel: str) -> Path | None:
    if "\x00" in rel:
        return None
    candidate = (root / rel.lstrip("/")).resolve()
    try:
        candidate.relative_to(root)
    except ValueError:
        return None
    return candidate if candidate.is_file() else None


def cache_control_for(path: Path) -> str:
    if path.suffix.lower() in (".gd2m", ".gd2b"):
        return "public, max-age=31536000, immutable"
    return "no-cache"


class StoreHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def resolve_target(self, raw_path: str) -> Path | None:
        clean = unquote(urlsplit(raw_path).path)
        if clean in ("/", "/index.html"):
            return self.server.web_root / "index.html"
        if clean == "/client.js":
            return self.server.web_root / "client.js"
        if clean == "/pack_worker.js":
            return self.server.web_root / "pack_worker.js"
        if clean.startswith("/audio/"):
            target = resolve_under(self.server.audio_dir, clean[len("/audio/"):])
            if target is not None and target.parent == self.server.audio_dir and target.suffix.lower() == ".js":
                return target
            return None
        if clean.startswith("/pkg/"):
            return resolve_under(self.server.pkg_dir, clean[len("/pkg/"):])
        if clean == "/replay.drp" and self.server.replay_file is not None:
            return self.server.replay_file
        if self.server.store_dir is not None:
            if clean.startswith("/store/"):
                return resolve_under(self.server.store_dir, clean[len("/store/"):])
            if clean.startswith("/pack/"):
                return resolve_under(self.server.store_dir, clean[len("/pack/"):])
        return None

    def send_file(self, path: Path, head_only: bool) -> None:
        size = path.stat().st_size
        ctype = MIME_MAP.get(path.suffix.lower()) or mimetypes.guess_type(path.name)[0] or "application/octet-stream"
        self.send_response(200)
        self.send_header("Cache-Control", cache_control_for(path))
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
    parser = argparse.ArgumentParser(description="Serve gemdota2_web and Pack v13 unified CAS store.")
    parser.add_argument("--pkg", type=Path, required=True, help="wasm-bindgen output directory containing gemdota2_web.js and .wasm")
    parser.add_argument("--replay", type=Path, help="optional .drp replay mounted at /replay.drp")
    parser.add_argument("--store", "--pack", dest="store", type=Path, help="optional Pack v13 CAS store mounted at /store/ and /pack/")
    parser.add_argument("--bind", default="127.0.0.1", help="bind host (default 127.0.0.1)")
    parser.add_argument("--port", type=int, default=8080, help="TCP port (default 8080; 0 takes a free one)")
    args = parser.parse_args()

    server = ThreadingHTTPServer((args.bind, args.port), StoreHandler)
    server.web_root = (repo / "crates" / "gemdota2_web").resolve(strict=True)
    server.audio_dir = (server.web_root / "audio").resolve(strict=True)
    server.pkg_dir = args.pkg.resolve(strict=True)
    server.replay_file = args.replay.resolve(strict=True) if args.replay else None
    server.store_dir = args.store.resolve(strict=True) if args.store else None

    url = f"http://{args.bind}:{server.server_address[1]}/"
    query = []
    if server.replay_file is not None:
        query.append("replay=/replay.drp")
    if server.store_dir is not None:
        query.append("pack=/store")
    if query:
        url += "?" + "&".join(query)
    try:
        with in_use(server.store_dir) if server.store_dir else contextlib.nullcontext():
            print(f"Serving gemdota2_web at {url}", flush=True)
            server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
