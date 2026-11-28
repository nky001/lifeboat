//! Database schema and migrations.

use rusqlite::Connection;

use crate::{JournalError, JournalResult};

const VERSION: i64 = 1;

const V1: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE runs (
    run_id            TEXT PRIMARY KEY,
    project           TEXT NOT NULL,
    state             TEXT NOT NULL,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    request           TEXT NOT NULL,
    verdict           TEXT,
    message           TEXT,
    cancel_requested  INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE events (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id  TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
    at      TEXT NOT NULL,
    state   TEXT NOT NULL,
    detail  TEXT NOT NULL
);
CREATE TABLE resources (
    run_id   TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
    kind     TEXT NOT NULL,
    name     TEXT NOT NULL,
    purpose  TEXT NOT NULL,
    status   TEXT NOT NULL,
    PRIMARY KEY (run_id, kind, name)
);
";

pub(crate) fn migrate(connection: &mut Connection) -> JournalResult<()> {
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let found: i64 = transaction.pragma_query_value(None, "user_version", |r| r.get(0))?;
    match found {
        0 => {
            transaction.execute_batch(V1)?;
            transaction.pragma_update(None, "user_version", VERSION)?;
        }
        VERSION => {}
        other => {
            return Err(JournalError::Corrupt(format!(
                "schema version {other}, this build supports {VERSION}"
            )));
        }
    }
    transaction.commit()?;
    Ok(())
}
