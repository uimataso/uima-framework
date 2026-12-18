//! Tests of opening and migrating.

use std::time::Duration;

use uima_core::FailureKind;
use uima_testing::{assert, check};

use super::*;
use crate::testing::{TestSqlite, test_migrator, testdata_migrator};

/// The path of `name` in `sqlite`'s directory.
fn path_in(sqlite: &TestSqlite, name: &str) -> SqlitePath {
    SqlitePath::new(sqlite.dir().join(name).to_str().unwrap()).unwrap()
}

#[tokio::test]
async fn connect_opens_the_file_creating_it_in_a_directory_that_is_there() {
    let sqlite = TestSqlite::new(&test_migrator().await).await;

    creates_a_missing_file_and_opens_it_again(&sqlite).await;
    fails_in_a_directory_that_isnt_there(&sqlite).await;
    fails_in_a_directory_it_cant_read(&sqlite).await;
    fails_on_a_file_that_isnt_a_database(&sqlite).await;
    the_pool_takes_its_size_and_acquire_timeout(&sqlite).await;
}

async fn creates_a_missing_file_and_opens_it_again(sqlite: &TestSqlite) {
    let path = path_in(sqlite, "new.sqlite3");
    check!(!path.as_path().exists());

    let created = Sqlite::connect(&path, &SqliteConfig::default())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE TABLE kept (id INTEGER PRIMARY KEY); INSERT INTO kept VALUES (1)")
        .execute(created.pool())
        .await
        .unwrap();
    created.pool().close().await;

    let opened = Sqlite::connect(&path, &SqliteConfig::default())
        .await
        .unwrap();
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM kept")
        .fetch_one(opened.pool())
        .await
        .unwrap();
    check!(kept == 1);
}

async fn fails_in_a_directory_that_isnt_there(sqlite: &TestSqlite) {
    let path = path_in(sqlite, "missing/app.sqlite3");

    let error = Sqlite::connect(&path, &SqliteConfig::default())
        .await
        .unwrap_err();
    check!(
        error.to_string() == format!("the directory of {path} doesn't exist; create it beforehand")
    );
    check!(!path.as_path().exists());
}

/// Opening a database in a directory it can't read fails saying so, rather than
/// that the directory isn't there.
async fn fails_in_a_directory_it_cant_read(sqlite: &TestSqlite) {
    use std::os::unix::fs::PermissionsExt as _;

    let locked = sqlite.dir().join("locked");
    std::fs::create_dir_all(locked.join("data")).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let path = path_in(sqlite, "locked/data/app.sqlite3");

    let error = Sqlite::connect(&path, &SqliteConfig::default()).await;
    // Before checking, so the directory can be removed when it fails.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

    let error = error.unwrap_err();
    check!(error.to_string() == format!("failed to read the directory of {path}"));
    let io = error.downcast_ref::<std::io::Error>();
    check!(io.map(std::io::Error::kind) == Some(std::io::ErrorKind::PermissionDenied));
}

async fn fails_on_a_file_that_isnt_a_database(sqlite: &TestSqlite) {
    let path = path_in(sqlite, "notes.txt");
    std::fs::write(
        path.as_path(),
        "not a database, long enough to have a header to read",
    )
    .unwrap();

    let error = Sqlite::connect(&path, &SqliteConfig::default())
        .await
        .unwrap_err();
    check!(error.to_string() == format!("failed to open {path}"));
}

async fn the_pool_takes_its_size_and_acquire_timeout(sqlite: &TestSqlite) {
    // Long enough that opening a connection fits in it on a busy machine.
    let acquire_timeout = AcquireTimeout::from_secs(2);
    let config = SqliteConfig {
        max_connections: MaxConnections::new(1).unwrap(),
        acquire_timeout,
        ..SqliteConfig::default()
    };
    let client = Sqlite::connect(&path_in(sqlite, "pool.sqlite3"), &config)
        .await
        .unwrap();

    let _held = client.conn().await.unwrap();
    let started = tokio::time::Instant::now();
    let waited = tokio::time::timeout(Duration::from_secs(10), client.conn())
        .await
        .expect("the acquire gives up before 10s");
    assert!(let Err(failure) = waited);
    check!(failure.kind() == FailureKind::Timeout);
    check!(started.elapsed() >= acquire_timeout.get());
}

#[tokio::test]
async fn connections_keep_commits_on_disk_and_check_foreign_keys() {
    let sqlite = TestSqlite::new(&test_migrator().await).await;
    let config = SqliteConfig {
        busy_timeout: BusyTimeout::new(Duration::from_micros(1500)).unwrap(),
        ..SqliteConfig::default()
    };
    let client = sqlite.isolated_with(&config).await;

    // Each connection of the pool, held at once, so every one is checked.
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(client.pool().acquire().await.unwrap());
    }
    for conn in &mut held {
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&mut **conn)
            .await
            .unwrap();
        let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&mut **conn)
            .await
            .unwrap();
        // 2 is FULL.
        let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(&mut **conn)
            .await
            .unwrap();
        let busy_timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
            .fetch_one(&mut **conn)
            .await
            .unwrap();
        check!(mode == "wal");
        check!(foreign_keys == 1);
        check!(synchronous == 2);
        check!(busy_timeout == 2);
    }
}

#[tokio::test]
async fn migrate_in_keeps_each_prefix_s_tables_and_records_apart() {
    let sqlite = TestSqlite::new(&test_migrator().await).await;
    let client = sqlite.isolated().await;
    let migrator = testdata_migrator("prefixed").await;
    let (users, admins) = (
        TablePrefix::new("users").unwrap(),
        TablePrefix::new("admins").unwrap(),
    );

    client.migrate_in(&users, &migrator).await.unwrap();
    client.migrate_in(&admins, &migrator).await.unwrap();
    // Again, as when the app starts next, which runs nothing new.
    client.migrate_in(&users, &migrator).await.unwrap();

    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' \
         AND name NOT IN ('users', 'probes', '_sqlx_migrations') ORDER BY name",
    )
    .fetch_all(client.pool())
    .await
    .unwrap();
    check!(
        names
            == [
                "admins__sqlx_migrations",
                "admins_items",
                "admins_items_data",
                "users__sqlx_migrations",
                "users_items",
                "users_items_data",
            ]
    );
    for prefix in [&users, &admins] {
        let ran: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM {prefix}__sqlx_migrations"
        )))
        .fetch_one(client.pool())
        .await
        .unwrap();
        check!(ran == 2, "{prefix}");
    }

    sqlx::query("INSERT INTO users_items (name) VALUES ('kept')")
        .execute(client.pool())
        .await
        .unwrap();
    let data: String = sqlx::query_scalar("SELECT data FROM users_items")
        .fetch_one(client.pool())
        .await
        .unwrap();
    check!(data == "{}");
    let in_admins: i64 = sqlx::query_scalar("SELECT count(*) FROM admins_items")
        .fetch_one(client.pool())
        .await
        .unwrap();
    check!(in_admins == 0);
}

#[tokio::test]
async fn migrate_in_refuses_a_migration_without_its_placeholder() {
    let sqlite = TestSqlite::new(&test_migrator().await).await;
    let client = sqlite.isolated().await;
    let prefix = TablePrefix::new("users").unwrap();

    for (dir, reason) in [
        ("unprefixed", "migration 1 has no {prefix}"),
        (
            "misspelled",
            "migration 1 has {prefx}, where only {prefix} is replaced",
        ),
    ] {
        let error = client
            .migrate_in(&prefix, &testdata_migrator(dir).await)
            .await
            .unwrap_err();
        check!(error.to_string() == "failed to migrate sqlite with prefix users");
        let chain = format!("{error:#}");
        check!(chain.ends_with(reason), "{dir}: {chain}");
    }
    let tables: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sqlite_schema WHERE name LIKE 'users_%'")
            .fetch_one(client.pool())
            .await
            .unwrap();
    check!(tables == 0);
}

#[test]
fn a_placeholder_is_a_lowercase_word_in_braces() {
    for (sql, left) in [
        ("CREATE TABLE {prefx}_a ()", Some("{prefx}")),
        ("'{}' {a_b}", Some("{a_b}")),
        ("'{}' '{\"a\": 1}' {A} { prefix }", None),
        ("{{prefix}", Some("{prefix}")),
        ("trailing {", None),
    ] {
        check!(placeholder_left(sql) == left, "{sql}");
    }
}

#[tokio::test]
async fn debug_shows_the_path() {
    let path = SqlitePath::new("/data/app.sqlite3").unwrap();
    // A pool that never connects, as `Debug` needs none.
    let pool = SqlitePoolOptions::new()
        .connect_lazy_with(SqliteConnectOptions::new().filename(path.as_path()));
    let client = Sqlite {
        source: crate::Pool { pool, path },
    };

    assert!(
        format!("{client:?}") == r#"Sqlite { source: Pool { path: "/data/app.sqlite3", .. } }"#
    );
}
