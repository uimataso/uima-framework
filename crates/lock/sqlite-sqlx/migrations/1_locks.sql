CREATE TABLE {prefix}_uima_locks (
  key TEXT PRIMARY KEY,
  token BLOB NOT NULL,
  -- Microseconds since the Unix epoch, by SQLite's clock.
  expires_at INTEGER NOT NULL
) STRICT;
