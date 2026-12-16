-- Times are microseconds since the Unix epoch, by SQLite's clock.
CREATE TABLE {prefix}_uima_tasks (
  -- `AUTOINCREMENT`, so a completed task's id never comes back for another, which a claim of the
  -- one before would then write.
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  -- `TaskKind`'s rule, so a trigger can't add a task no worker can claim.
  kind TEXT NOT NULL CHECK (length(kind) BETWEEN 1 AND 63 AND kind NOT GLOB '*[^a-z0-9.-]*'),
  payload TEXT NOT NULL CHECK (json_valid(payload)),
  -- How many times it was claimed.
  attempt INTEGER NOT NULL DEFAULT 0,
  added_at INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000000 AS INTEGER)),
  -- When a claim may take it. A claim moves it to the end of the lease.
  due_at INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000000 AS INTEGER)),
  given_up_at INTEGER,
  -- What the task failed with last, its error's chain.
  last_error TEXT
) STRICT;

CREATE INDEX {prefix}_uima_tasks_due ON {prefix}_uima_tasks (kind, due_at, id)
WHERE given_up_at IS NULL;

CREATE INDEX {prefix}_uima_tasks_given_up ON {prefix}_uima_tasks (kind)
WHERE given_up_at IS NOT NULL;
