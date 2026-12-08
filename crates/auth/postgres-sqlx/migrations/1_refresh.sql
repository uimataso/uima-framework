CREATE TABLE uima_refresh_families (
  uid UUID PRIMARY KEY,
  subject TEXT NOT NULL,
  generation BIGINT NOT NULL,
  rotated_at TIMESTAMPTZ NOT NULL,
  idle_expires_at TIMESTAMPTZ NOT NULL,
  expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX uima_refresh_families_subject ON uima_refresh_families (subject);

-- When each sign-in ends, as the purge looks it up.
CREATE INDEX uima_refresh_families_ends_at
ON uima_refresh_families (LEAST(idle_expires_at, expires_at));

CREATE TABLE uima_refresh_tokens (
  -- The SHA-256 of the token.
  hash BYTEA PRIMARY KEY,
  family_uid UUID NOT NULL REFERENCES uima_refresh_families (uid) ON DELETE CASCADE,
  generation BIGINT NOT NULL
);

CREATE INDEX uima_refresh_tokens_family ON uima_refresh_tokens (family_uid, generation);
