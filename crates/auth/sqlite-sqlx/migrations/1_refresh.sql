-- Times are microseconds since the Unix epoch.
CREATE TABLE {prefix}_uima_refresh_families (
  uid BLOB PRIMARY KEY,
  subject TEXT NOT NULL,
  generation INTEGER NOT NULL,
  rotated_at INTEGER NOT NULL,
  idle_expires_at INTEGER NOT NULL,
  -- None for a sign-in without a max, which lasts while it is refreshed.
  expires_at INTEGER
) STRICT;

CREATE INDEX {prefix}_uima_refresh_families_subject ON {prefix}_uima_refresh_families (subject);

-- When each sign-in ends, as the purge looks it up. SQLite's `min` of a NULL is NULL, so
-- `ifnull` makes one without a max end when it idles.
CREATE INDEX {prefix}_uima_refresh_families_ends_at
ON {prefix}_uima_refresh_families (min(idle_expires_at, ifnull(expires_at, idle_expires_at)));

CREATE TABLE {prefix}_uima_refresh_tokens (
  -- The SHA-256 of the token.
  hash BLOB PRIMARY KEY,
  family_uid BLOB NOT NULL
    REFERENCES {prefix}_uima_refresh_families (uid) ON DELETE CASCADE,
  generation INTEGER NOT NULL
) STRICT;

CREATE INDEX {prefix}_uima_refresh_tokens_family ON {prefix}_uima_refresh_tokens (family_uid);
