CREATE TABLE uima_tasks (
  id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  -- `TaskKind`'s rule, so a trigger can't add a task no worker can claim.
  kind TEXT NOT NULL CHECK (kind ~ '^[a-z0-9.-]{1,63}$'),
  -- JSON, not JSONB, which can't hold the `\u0000` a string may.
  payload JSON NOT NULL,
  -- How many times it was claimed.
  attempt BIGINT NOT NULL DEFAULT 0,
  added_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
  -- When a claim may take it. A claim moves it to the end of the lease.
  due_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
  given_up_at TIMESTAMPTZ
);

CREATE INDEX uima_tasks_due ON uima_tasks (kind, due_at, id) WHERE given_up_at IS NULL;

CREATE INDEX uima_tasks_given_up ON uima_tasks (kind) WHERE given_up_at IS NOT NULL;

-- For an app's trigger to add a task by, from any `search_path`. The function keeps the current one,
-- with `pg_temp` last, or Postgres would look there first and find a caller's own `uima_tasks`.
SELECT set_config('search_path', current_setting('search_path') || ', pg_temp', TRUE);

CREATE FUNCTION uima_enqueue_task(kind TEXT, payload JSON) RETURNS VOID
LANGUAGE sql
SET search_path FROM CURRENT
AS $$
  INSERT INTO uima_tasks (kind, payload) VALUES (kind, payload);
$$;
