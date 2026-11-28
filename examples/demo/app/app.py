"""Shelf: a tiny library catalogue, built to show what Lifeboat catches.

APP_VERSION selects the release:
  1.0  what "production" runs
  2.0  adds a language filter. It has a bug, planted on purpose: the migration
       only fills in the language of books added since 2020, and the catalogue
       now hides books that have none. Everything still starts and stays healthy.
  2.1  the same feature with the migration fixed
"""

import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pg8000.native

VERSION = os.environ["APP_VERSION"]
HAS_LANGUAGES = VERSION != "1.0"


def log(message):
    print(message, flush=True)


def connect():
    last = None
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


def migrate(db):
    if not HAS_LANGUAGES:
        return
    db.run("ALTER TABLE books ADD COLUMN IF NOT EXISTS language text")
    if VERSION == "2.0":
        db.run("UPDATE books SET language = 'en' "
               "WHERE language IS NULL AND added_on >= DATE '2020-01-01'")
    else:
        db.run("UPDATE books SET language = 'en' WHERE language IS NULL")


def count_books(db):
    visible = " WHERE language IS NOT NULL" if HAS_LANGUAGES else ""
    return db.run("SELECT count(*) FROM books" + visible)[0][0]


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/health":
            body = {"status": "ok"}
        elif self.path == "/api/books":
            db = connect()
            body = {"count": count_books(db)}
            db.close()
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


def main():
    log(f"shelf {VERSION} starting")
    db = connect()
    try:
        migrate(db)
    except Exception as error:
        log(f"FATAL: migration failed: {error}")
        sys.exit(1)
    db.close()
    log("ready")
    ThreadingHTTPServer(("0.0.0.0", 8000), Handler).serve_forever()


if __name__ == "__main__":
    main()
