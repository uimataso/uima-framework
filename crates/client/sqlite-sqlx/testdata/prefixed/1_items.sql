CREATE TABLE {prefix}_items (
  name TEXT PRIMARY KEY,
  -- Not a placeholder, as a JSON default may hold braces.
  data TEXT NOT NULL DEFAULT '{}'
) STRICT;

CREATE INDEX {prefix}_items_data ON {prefix}_items (data);
