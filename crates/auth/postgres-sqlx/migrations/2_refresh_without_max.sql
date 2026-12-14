-- A sign-in without a max lasts while it is refreshed. The purge's LEAST skips its NULL.
-- The release before can't read such a sign-in, so a service gives its sign-ins a max until no
-- instance of that release runs.
ALTER TABLE uima_refresh_families ALTER COLUMN expires_at DROP NOT NULL;
