-- `migrate_in` runs migrations with their schema alone on `search_path`, so an unqualified name
-- can't reach another schema's table; this fails the migration when anything else is on it.
DO $$
BEGIN
  IF current_setting('search_path') <> format('"%s"', current_schema()) THEN
    RAISE EXCEPTION 'migrated with search_path %', current_setting('search_path');
  END IF;
END
$$;
