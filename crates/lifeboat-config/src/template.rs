/// The commented configuration written by `lifeboat init`.
pub const TEMPLATE: &str = r#"# Lifeboat configuration. Full reference: docs/CONFIGURATION.md
version = 1

[deployment]
# Compose files in override order. Leave empty to use compose.yaml / docker-compose.yml.
compose_files = []
# project = "my-stack"

[candidate.images]
# The versions you want to rehearse.
# app = "ghcr.io/example/app:2.0.0"

[candidate.environment_from_host]
# New credentials the candidate needs, read from the environment of `lifeboat`.
# app = ["APP_SECRET_KEY"]

[rehearsal]
# Services that cannot or need not be rehearsed (for example a reverse proxy).
exclude_services = []
# Mounts to leave empty, as "service:/path/in/container".
skip_mounts = []
strategy = "sequential"        # or "parallel" when memory allows
startup_timeout_secs = 600
stability_window_secs = 20
keep_on_failure = false
# After the upgrade, start the *current* versions on the upgraded data to see
# whether you could go back: "off", "check" (report it) or "require" (fail the run).
rollback = "off"

[resources]
memory_mb_per_service = 1024
cpus_per_service = 2.0
pids_per_service = 1024
min_free_disk_mb = 2048

[snapshot]
# Weakest acceptable consistency: "best-effort" or "application-consistent".
# Lifeboat never stops production; stop writers yourself to reach the latter.
require = "best-effort"

[database]
# Rows in these tables must survive the upgrade.
protected_tables = []          # e.g. ["public.documents_document"]

[files]
# "service:/path" prefixes whose files must survive unchanged / be ignored.
protected = []
ignored = []

# [[checks.http]]
# id = "api-health"
# service = "app"
# port = 8000
# path = "/api/health"
# expect_status = [200]
# measure = [{ name = "documents", pointer = "/count", rule = "not_decreased" }]
# headers_from_env = { Authorization = "APP_API_AUTH" }

# [[checks.sql]]
# id = "documents-without-owner"
# service = "db"
# query = "select count(*) from documents_document where owner_id is null"
# compare = "not_increased"

[reporting]
formats = ["json", "html", "junit"]
log_lines = 200
"#;
