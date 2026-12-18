//! Test helpers.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use sqlx::migrate::Migrator;
use tempfile::TempDir;

use crate::{Sqlite, SqliteConfig, SqlitePath};

/// The migrated database every case's database is copied from.
const TEMPLATE: &str = "template.sqlite3";

/// A directory of SQLite databases for one test function, where each case takes a
/// database of its own.
///
/// The migrations run once into a template that every case's database is copied
/// from. The directory is removed when the value drops.
///
/// ```no_run
/// # async fn run() {
/// use uima_client_sqlite_sqlx::testing::TestSqlite;
///
/// # static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate::Migrator::DEFAULT;
/// // static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");
///
/// let sqlite = TestSqlite::new(&MIGRATOR).await;
/// let first = sqlite.isolated().await;
/// let second = sqlite.isolated().await; // doesn't see what `first` wrote
/// # }
/// ```
pub struct TestSqlite {
    dir: TempDir,
    created: AtomicU32,
}

impl TestSqlite {
    /// Makes the directory and migrates the template database in it.
    ///
    /// # Panics
    ///
    /// If the directory can't be made or its path isn't a valid UTF-8 `SqlitePath`, the
    /// template database can't be opened, or a migration fails.
    pub async fn new(migrator: &Migrator) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("uima-test-sqlite")
            .tempdir()
            .expect("the test's directory is made");
        let template = Sqlite::connect(&path(dir.path(), TEMPLATE), &SqliteConfig::default())
            .await
            .expect("the template database opens");
        template
            .migrate(migrator)
            .await
            .expect("the migrations run on the template database");
        // Closing the last connection moves the write-ahead log into the file, so copying the
        // file alone copies every migration.
        template.pool().close().await;

        Self {
            dir,
            created: AtomicU32::new(0),
        }
    }

    /// A new database copied from the template, opened with the default config.
    ///
    /// # Panics
    ///
    /// If the database can't be copied or opened.
    pub async fn isolated(&self) -> Sqlite {
        self.isolated_with(&SqliteConfig::default()).await
    }

    /// A new database copied from the template, opened with `config`, so a case runs
    /// with the app's own settings.
    ///
    /// # Panics
    ///
    /// If the database can't be copied or opened.
    pub async fn isolated_with(&self, config: &SqliteConfig) -> Sqlite {
        let name = format!(
            "case_{}.sqlite3",
            self.created.fetch_add(1, Ordering::Relaxed)
        );
        let case = path(self.dir.path(), &name);
        tokio::fs::copy(self.dir.path().join(TEMPLATE), case.as_path())
            .await
            .expect("the case's database is copied from the template");
        Sqlite::connect(&case, config)
            .await
            .expect("the case's database opens")
    }

    /// The directory the databases are in.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }
}

/// The path of the database `name` in `dir`.
fn path(dir: &Path, name: &str) -> SqlitePath {
    let path: PathBuf = dir.join(name);
    SqlitePath::new(path.to_str().expect("the test's directory is UTF-8"))
        .expect("the test's database path is valid")
}

/// The migrations this crate's tests run.
#[cfg(test)]
pub(crate) async fn test_migrator() -> Migrator {
    testdata_migrator("migrations").await
}

/// The migrations in `testdata/{dir}`.
#[cfg(test)]
pub(crate) async fn testdata_migrator(dir: &str) -> Migrator {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(dir);
    Migrator::new(dir.as_path()).await.unwrap()
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;
    use crate::BusyTimeout;

    async fn names(sqlite: &Sqlite) -> Vec<String> {
        sqlx::query_scalar("SELECT name FROM users ORDER BY id")
            .fetch_all(sqlite.pool())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn each_case_gets_its_own_migrated_database() {
        let sqlite = TestSqlite::new(&test_migrator().await).await;

        isolated_databases_are_migrated_and_dont_share_rows(&sqlite).await;
        isolated_databases_have_their_own_files_even_at_once(&sqlite).await;
        an_isolated_database_opens_with_the_given_config(&sqlite).await;
    }

    async fn isolated_databases_are_migrated_and_dont_share_rows(sqlite: &TestSqlite) {
        let first = sqlite.isolated().await;
        let second = sqlite.isolated().await;

        sqlx::query("INSERT INTO users (id, name) VALUES (1, 'uima')")
            .execute(first.pool())
            .await
            .unwrap();

        check!(names(&first).await == ["uima"]);
        check!(names(&second).await.is_empty());
    }

    async fn isolated_databases_have_their_own_files_even_at_once(sqlite: &TestSqlite) {
        let (first, second, third) =
            tokio::join!(sqlite.isolated(), sqlite.isolated(), sqlite.isolated());

        let paths: std::collections::HashSet<_> = [first, second, third]
            .iter()
            .map(|client| client.path().clone())
            .collect();
        check!(paths.len() == 3);
    }

    async fn an_isolated_database_opens_with_the_given_config(sqlite: &TestSqlite) {
        let config = SqliteConfig {
            busy_timeout: BusyTimeout::from_secs(3),
            ..SqliteConfig::default()
        };
        let isolated = sqlite.isolated_with(&config).await;

        let timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
            .fetch_one(isolated.pool())
            .await
            .unwrap();
        check!(timeout == 3000);
        check!(names(&isolated).await.is_empty());
    }

    #[tokio::test]
    async fn the_directory_goes_away_with_it() {
        let sqlite = TestSqlite::new(&test_migrator().await).await;
        let dir = sqlite.dir().to_owned();
        let _isolated = sqlite.isolated().await;

        drop(sqlite);
        check!(!dir.exists());
    }
}
