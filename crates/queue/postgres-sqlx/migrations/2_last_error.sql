-- What the task failed with last, its error's chain. The release before leaves it alone.
ALTER TABLE uima_tasks ADD COLUMN last_error TEXT;
