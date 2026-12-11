use std::collections::BTreeMap;
use std::path::Path;
use std::{env, fs, io};

use sqlx::migrate::Migrator;

/// The environment variable that locks the new migrations.
const UPDATE: &str = "UPDATE_MIGRATIONS_LOCK";

/// Checks the migrations in `dir` against the lock file beside it, `migrations.lock` for
/// `migrations`, which has a line per migration with its number and checksum.
///
/// Every service commits its lock file, which keeps the migrations safe to run:
///
/// - A locked migration can't change or go away, since a database that ran it would then refuse to
///   migrate.
/// - A new migration's number is above every locked one's, so every database runs them in the same
///   order.
/// - Two branches that each add a migration conflict in git, so the later one to merge rebases
///   and sees the other's number.
///
/// Run the test with `UPDATE_MIGRATIONS_LOCK=1` to lock the new migrations, which leaves the lines
/// already there alone. Down migrations aren't checked.
///
/// ```no_run
/// use uima_client_postgres_sqlx::testing::check_migrations_lock;
///
/// # /*
/// #[tokio::test]
/// # */
/// async fn migrations_are_locked() {
///     check_migrations_lock(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).await;
/// }
/// ```
///
/// # Panics
///
/// If a migration breaks a rule above or isn't locked, or a file can't be read or written.
pub async fn check_migrations_lock(dir: impl AsRef<Path>) {
    let update = env::var_os(UPDATE).is_some();
    if let Err(problem) = check(dir.as_ref(), update).await {
        panic!("{problem}");
    }
}

/// A migration's number and checksum, as a line of the lock file has them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    version: i64,
    checksum: String,
}

/// Checks `dir` against its lock file, which gets the new migrations when `update`.
async fn check(dir: &Path, update: bool) -> Result<(), String> {
    // Read from disk, since `sqlx::migrate!` doesn't notice a file added after the last build.
    let files = Migrator::new(dir).await.map_err(|error| {
        format!(
            "failed to read the migrations in {}: {error}",
            dir.display()
        )
    })?;
    let files: Vec<Entry> = files
        .iter()
        .filter(|migration| migration.migration_type.is_up_migration())
        .map(|migration| Entry {
            version: migration.version,
            checksum: hex(&migration.checksum),
        })
        .collect();

    let path = dir.with_extension("lock");
    let lock = match fs::read_to_string(&path) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("failed to read {}: {error}", path.display())),
    };

    let new = new_migrations(&parse(&lock)?, &files)?;
    if new.is_empty() {
        return Ok(());
    }
    if !update {
        let versions: Vec<String> = new.iter().map(|entry| entry.version.to_string()).collect();
        return Err(format!(
            "new migrations aren't in {}: {}\nTo add them, run:\n  {}",
            path.display(),
            versions.join(", "),
            update_command(),
        ));
    }
    fs::write(&path, with_lines(lock, &new))
        .map_err(|error| format!("failed to write {}: {error}", path.display()))
}

/// The lock file's entries, whose numbers go up.
fn parse(lock: &str) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = Vec::new();
    for line in lock.lines() {
        let entry = parse_line(line).ok_or_else(|| {
            format!(
                "migrations.lock has a line that isn't a migration's number and checksum: {line:?}\n\
                 After a merge conflict, take main's migrations.lock and lock your own migrations \
                 again."
            )
        })?;
        if let Some(last) = entries.last()
            && entry.version <= last.version
        {
            return Err(format!(
                "migrations.lock has migration {} after {}, but the numbers must go up.\n\
                 Take main's migrations.lock, number your own migrations above its last one, and \
                 lock them again.",
                entry.version, last.version,
            ));
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn parse_line(line: &str) -> Option<Entry> {
    let (version, checksum) = line.split_once(' ')?;
    let is_hex = !checksum.is_empty() && checksum.chars().all(|c| c.is_ascii_hexdigit());
    is_hex.then_some(Entry {
        version: version.parse().ok()?,
        checksum: checksum.to_owned(),
    })
}

/// The migrations in `files` to add to `locked`, in order, or every rule the files break.
fn new_migrations(locked: &[Entry], files: &[Entry]) -> Result<Vec<Entry>, String> {
    let mut problems = Vec::new();

    let mut by_version: BTreeMap<i64, &Entry> = BTreeMap::new();
    for file in files {
        if by_version.insert(file.version, file).is_some() {
            problems.push(format!(
                "two migrations have the number {}.\n\
                 Give the one that isn't on main a number above main's last one.",
                file.version,
            ));
        }
    }
    // Which of two files is the locked one is unclear, so the checks below would mislead.
    if !problems.is_empty() {
        return Err(problems.join("\n\n"));
    }

    for Entry { version, checksum } in locked {
        let (problem, restore) = match by_version.remove(version) {
            None => ("is locked, but its file is gone", "Restore the file."),
            Some(file) if file.checksum != *checksum => (
                "changed since it was locked",
                "Restore the file, and make the change in a new migration.",
            ),
            Some(_) => continue,
        };
        problems.push(format!(
            "migration {version} {problem}.\n{restore}\n\
             Only if it was never on main, delete its line from migrations.lock instead and lock \
             your migrations again."
        ));
    }

    if let Some(last) = locked.last() {
        for version in by_version.keys().filter(|version| **version < last.version) {
            problems.push(format!(
                "migration {version} is new, but migration {} is already locked.\n\
                 Give it a number above {}.",
                last.version, last.version,
            ));
        }
    }

    if problems.is_empty() {
        Ok(by_version.into_values().cloned().collect())
    } else {
        Err(problems.join("\n\n"))
    }
}

/// `lock` with a line for each of `new` at its end.
fn with_lines(mut lock: String, new: &[Entry]) -> String {
    if !lock.is_empty() && !lock.ends_with('\n') {
        lock.push('\n');
    }
    for Entry { version, checksum } in new {
        lock.push_str(&format!("{version} {checksum}\n"));
    }
    lock
}

/// The command that runs this test again and locks the new migrations.
fn update_command() -> String {
    let package = env::var("CARGO_PKG_NAME").unwrap_or_default();
    // The test runner names a test's thread after it.
    let thread = std::thread::current();
    let test = thread.name().unwrap_or_default();
    format!("{UPDATE}=1 cargo test -p {package} --all-features -- --exact {test}")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use uima_testing::{assert, check};

    use super::*;

    /// A project with migrations and a lock file.
    struct Project {
        root: tempfile::TempDir,
    }

    impl Project {
        /// A project with `files` in its migrations, all locked.
        async fn locked(files: &[(&str, &str)]) -> Self {
            let project = Self {
                root: tempfile::tempdir().unwrap(),
            };
            fs::create_dir(project.dir()).unwrap();
            for (name, sql) in files {
                project.write(name, sql);
            }
            check(&project.dir(), true).await.unwrap();
            project
        }

        fn dir(&self) -> PathBuf {
            self.root.path().join("migrations")
        }

        fn write(&self, name: &str, sql: &str) {
            fs::write(self.dir().join(name), sql).unwrap();
        }

        fn remove(&self, name: &str) {
            fs::remove_file(self.dir().join(name)).unwrap();
        }

        fn lock(&self) -> String {
            fs::read_to_string(self.root.path().join("migrations.lock")).unwrap()
        }

        fn write_lock(&self, lock: &str) {
            fs::write(self.root.path().join("migrations.lock"), lock).unwrap();
        }

        /// The problem the check finds, the same when updating, which leaves the lock file alone.
        async fn problem(&self) -> String {
            let lock = self.lock();
            let problem = check(&self.dir(), false).await.unwrap_err();
            check!(check(&self.dir(), true).await == Err(problem.clone()));
            check!(self.lock() == lock);
            problem
        }
    }

    const TWO: &[(&str, &str)] = &[
        ("0001_users.sql", "CREATE TABLE users ();"),
        ("0002_posts.sql", "CREATE TABLE posts ();"),
    ];

    #[tokio::test]
    async fn locked_migrations_pass() {
        let project = Project::locked(TWO).await;

        check!(check(&project.dir(), false).await == Ok(()));
    }

    #[tokio::test]
    async fn the_checksum_is_the_sha_384_sqlx_records() {
        let project = Project::locked(&[("1_one.sql", "SELECT 1;")]).await;

        // printf 'SELECT 1;' | sha384sum
        check!(
            project.lock()
                == concat!(
                    "1 ",
                    "26e71cc37450b183fb5bb72ec4f644ed27de1b55fad3d4d6",
                    "cfb0ca0d71f42ca990911d74649814105a190325e15d2092\n",
                )
        );
    }

    #[tokio::test]
    async fn a_new_migration_fails_until_locked_at_the_end() {
        let project = Project::locked(TWO).await;
        let before = project.lock();
        project.write("0003_tags.sql", "CREATE TABLE tags ();");

        let problem = check(&project.dir(), false).await.unwrap_err();
        check!(problem.contains("migrations.lock: 3\n"), "{problem}");
        check!(
            problem.ends_with(
                "UPDATE_MIGRATIONS_LOCK=1 cargo test -p uima-client-postgres-sqlx --all-features \
                 -- --exact \
                 testing::migrations_lock::tests::a_new_migration_fails_until_locked_at_the_end"
            ),
            "{problem}"
        );
        check!(project.lock() == before);

        check!(check(&project.dir(), true).await == Ok(()));
        check!(check(&project.dir(), false).await == Ok(()));
        let after = project.lock();
        assert!(let Some(added) = after.strip_prefix(&before));
        check!(added.starts_with("3 "));
        check!(added.lines().count() == 1);
    }

    #[tokio::test]
    async fn locking_ends_a_last_line_that_has_no_newline() {
        let project = Project::locked(TWO).await;
        project.write_lock(project.lock().trim_end());
        project.write("0003_tags.sql", "CREATE TABLE tags ();");

        check!(check(&project.dir(), true).await == Ok(()));
        check!(check(&project.dir(), false).await == Ok(()));
        check!(project.lock().lines().count() == 3);
    }

    #[tokio::test]
    async fn a_locked_migration_cant_change() {
        let project = Project::locked(TWO).await;
        project.write("0001_users.sql", "CREATE TABLE users (id int);");

        let problem = project.problem().await;
        check!(
            problem.starts_with("migration 1 changed since it was locked."),
            "{problem}"
        );
        check!(!problem.contains(UPDATE));
    }

    #[tokio::test]
    async fn a_locked_migration_cant_go_away() {
        let project = Project::locked(TWO).await;
        project.remove("0002_posts.sql");

        let problem = project.problem().await;
        check!(
            problem.starts_with("migration 2 is locked, but its file is gone."),
            "{problem}"
        );
    }

    #[tokio::test]
    async fn two_migrations_cant_have_one_number() {
        let project = Project::locked(TWO).await;
        // One of them locked, then neither.
        for name in ["0002_tags.sql", "0003_tags.sql", "0003_likes.sql"] {
            project.write(name, "CREATE TABLE tags ();");
        }

        let problem = project.problem().await;
        check!(
            problem.contains("two migrations have the number 2."),
            "{problem}"
        );
        check!(
            problem.contains("two migrations have the number 3."),
            "{problem}"
        );
        check!(!problem.contains("changed"), "{problem}");
    }

    #[tokio::test]
    async fn a_new_migration_cant_have_a_number_below_a_locked_one() {
        let project = Project::locked(&[("1_users.sql", ""), ("3_posts.sql", "")]).await;
        project.write("2_tags.sql", "");
        project.write("4_likes.sql", "");

        let problem = project.problem().await;
        check!(
            problem.starts_with("migration 2 is new, but migration 3 is already locked."),
            "{problem}"
        );
        check!(!problem.contains("migration 4"), "{problem}");
    }

    #[tokio::test]
    async fn every_broken_migration_is_reported() {
        let project = Project::locked(TWO).await;
        project.write("0001_users.sql", "CREATE TABLE users (id int);");
        project.remove("0002_posts.sql");

        let problem = project.problem().await;
        check!(problem.contains("migration 1 changed"), "{problem}");
        check!(problem.contains("migration 2 is locked"), "{problem}");
    }

    #[tokio::test]
    async fn numbers_in_the_lock_file_must_go_up() {
        let project = Project::locked(TWO).await;
        let lock = project.lock();
        let (first, second) = lock.split_once('\n').unwrap();

        // As when a merge conflict keeps both sides' lines.
        for lock in [
            format!("{first}\n{second}{second}"),
            format!("{second}{first}\n"),
        ] {
            project.write_lock(&lock);
            let problem = project.problem().await;
            check!(problem.contains("the numbers must go up"), "{problem}");
        }
    }

    #[tokio::test]
    async fn a_line_that_isnt_a_migration_fails() {
        let project = Project::locked(TWO).await;
        let lock = project.lock();

        for line in ["<<<<<<< HEAD", "=======", "", "3", "3 ", "3 xyz", "x ab"] {
            project.write_lock(&format!("{lock}{line}\n"));
            let problem = project.problem().await;
            check!(problem.contains(&format!("{line:?}")), "{problem}");
        }
    }

    #[tokio::test]
    async fn down_migrations_arent_checked() {
        let project = Project::locked(&[("1_users.up.sql", ""), ("1_users.down.sql", "")]).await;
        project.write("1_users.down.sql", "DROP TABLE users;");

        check!(check(&project.dir(), false).await == Ok(()));
        check!(project.lock().lines().count() == 1);
    }

    #[tokio::test]
    async fn a_directory_that_isnt_there_fails() {
        let project = Project::locked(TWO).await;

        let problem = check(&project.root.path().join("none"), true).await;
        check!(let Err(_) = problem);
    }

    #[tokio::test]
    #[should_panic = "migration 1 changed since it was locked"]
    async fn check_migrations_lock_panics_with_the_problem() {
        let project = Project::locked(TWO).await;
        project.write("0001_users.sql", "");

        check_migrations_lock(project.dir()).await;
    }
}
