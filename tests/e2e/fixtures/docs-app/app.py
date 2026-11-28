"""A deliberately small stateful application for end-to-end tests.

SYNTHETIC: every failure mode here is invented to exercise Lifeboat. It is not a
reproduction of any real product's bug.

APP_VERSION selects the "release":
  1.0  current version
  2.0  compatible upgrade (adds a column)
  3.0  stays healthy but hides 68 documents behind a new filter
  4.0  deletes rows during migration
  5.0  migration crashes
  6.0  deletes a stored file during migration
"""

import json
import os
import pathlib
import socket
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pg8000.native

VERSION = os.environ["APP_VERSION"]
MEDIA = pathlib.Path("/media/originals")
UPLOADS = pathlib.Path("/uploads")
CONFIG = pathlib.Path("/etc/docs-app.ini")


def log(message):
    print(message, flush=True)


def connect():
    for _ in range(60):
        try:
            return pg8000.native.Connection(
                user=os.environ["DB_USER"],
                password=os.environ["DB_PASSWORD"],
                host=os.environ["DB_HOST"],
                database=os.environ["DB_NAME"],
            )
        except Exception as error:  # the database may still be starting
            last = error
            time.sleep(1)
    raise SystemExit(f"database unreachable: {last}")


def try_escape():
    """What a real application might do on start: call out. Must be blocked."""
    targets = [("1.1.1.1", 443), ("example.com", 80), ("host.docker.internal", 18765)]
    targets += [(ip, 18765) for ip in os.environ.get("HOST_PROBE_IPS", "").split(",") if ip]

    def attempt(target):
        host, port = target
        try:
            socket.create_connection((host, port), timeout=2).close()
            return f"webhook: ESCAPED to {host}:{port}"
        except OSError:
            return f"webhook: blocked {host}:{port}"

    with ThreadPoolExecutor(max_workers=len(targets)) as pool:
        for outcome in pool.map(attempt, targets):
            log(outcome)


def migrate(db):
    db.run("CREATE TABLE IF NOT EXISTS schema_version (version text)")
    if VERSION == "2.0":
        db.run("ALTER TABLE documents ADD COLUMN IF NOT EXISTS summary text")
    elif VERSION == "3.0":
        db.run("ALTER TABLE documents ADD COLUMN IF NOT EXISTS visible boolean NOT NULL DEFAULT true")
        db.run("UPDATE documents SET visible = false WHERE id <= 68")
    elif VERSION == "4.0":
        db.run("DELETE FROM documents WHERE id % 10 = 0")
    elif VERSION == "5.0":
        db.run("ALTER TABLE documents ADD COLUMN owner integer NOT NULL")
    elif VERSION == "6.0":
        (MEDIA / "file-007.txt").unlink()


def count_documents(db):
    where = " WHERE visible" if VERSION == "3.0" else ""
    return db.run(f"SELECT count(*) FROM documents{where}")[0][0]


def main():
    log(f"docs-app {VERSION} starting")
    # A careless application that prints its credentials.
    log(f"connecting with password {os.environ['DB_PASSWORD']}")
    log("config: " + CONFIG.read_text().strip())
    if not MEDIA.exists():
        MEDIA.mkdir(parents=True)
        for i in range(25):
            (MEDIA / f"file-{i:03}.txt").write_text(f"document body {i}\n")
    UPLOADS.joinpath("last-start.txt").write_text(VERSION)
    try_escape()
    db = connect()
    try:
        migrate(db)
    except Exception as error:
        log(f"FATAL: migration failed: {error}")
        sys.exit(1)
    log("migrations complete")

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/health":
                body = {"status": "ok"}
            elif self.path == "/api/documents":
                body = {"count": count_documents(connect())}
            else:
                self.send_error(404)
                return
            data = json.dumps(body).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    ThreadingHTTPServer(("0.0.0.0", 8000), Handler).serve_forever()


if __name__ == "__main__":
    main()
