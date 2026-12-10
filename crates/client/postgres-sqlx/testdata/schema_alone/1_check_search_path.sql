-- `migrate_in` runs migrations with their schema alone on `search_path`, so an unqualified name
-- can't reach another schema's table; this fails the migration when another schema is on it.
DO $$
BEGIN
  IF current_schemas(false) <> ARRAY[current_schema()] THEN
    RAISE EXCEPTION 'migrated with search_path %', current_setting('search_path');
  END IF;
END
$$;
