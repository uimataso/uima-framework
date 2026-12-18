//! Keeps a project's migrations safe to run, with a `migrations.lock` committed
//! beside them.
//!
//! # Examples
//!
//! ```no_run
//! use uima_migrations_lock::check_migrations_lock;
//!
//! # /*
//! #[tokio::test]
//! # */
//! async fn migrations_are_locked() {
//!     check_migrations_lock(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations")).await;
//! }
//! ```

use std::collections::BTreeMap;
use std::path::Path;
use std::{env, fs, io};

use sqlx::migrate::Migrator;

/// The lock file's name, which sqlx skips since it doesn't end in `.sql`.
const LOCK: &str = "migrations.lock";
/// The environment variable that locks the new migrations.
const UPDATE: &str = "UPDATE_MIGRATIONS_LOCK";

/// Checks the migrations in `dir` against the `migrations.lock` there, which has a
/// line per migration with its name and checksum.
///
/// With the lock file committed:
///
/// - A locked migration can't change, go away or be renamed unless its line does
///   too, which shows in review. A database that ran a migration refuses to migrate
///   once it changes or goes away.
/// - A new migration's number is above every locked one's, so every database runs
///   them in the same order.
/// - Two branches that each add a migration conflict in git, so the later one to
///   merge rebases and sees the other's number.
///
/// Run the test with `UPDATE_MIGRATIONS_LOCK=1` to lock the new migrations, which
/// leaves the lines already there alone. Down migrations aren't checked.
///
/// # Panics
///
/// If a migration breaks a rule above or isn't locked, or a file can't be read or
/// written.
pub async fn check_migrations_lock(dir: impl AsRef<Path>) {
    let update = env::var_os(UPDATE).is_some();
    if let Err(problem) = check_dir(dir.as_ref(), update).await {
        panic!("U-MIGRATIONS-LOCK: {problem}");
    }
}

/// Checks `dir` against its lock file, which gets the new migrations when `update`.
async fn check_dir(dir: &Path, update: bool) -> Result<(), String> {
    let path = dir.join(LOCK);
    let lock = match fs::read_to_string(&path) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("failed to read {}: {error}", path.display())),
    };

    let files = migrations(dir).await?;
    let new = new_migrations(&parse(&lock)?, files)?;
    if new.is_empty() {
        return Ok(());
    }
    if !update {
        let names: Vec<&str> = new.iter().map(|entry| entry.name.as_str()).collect();
        return Err(format!(
            "new migrations aren't in {}: {}\nTo add them, run:\n  {}",
            path.display(),
            names.join(", "),
            update_command(),
        ));
    }
    fs::write(&path, with_lines(lock, &new))
        .map_err(|error| format!("failed to write {}: {error}", path.display()))
}

/// A migration, as a line of the lock file has it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The file's name up to `.sql` or `.up.sql`.
    name: String,
    /// The number `name` starts with.
    version: i64,
    checksum: String,
}

/// The migrations in `dir` by number, down migrations left out.
///
/// Read from disk, since `sqlx::migrate!` doesn't notice a file added after the
/// last build.
async fn migrations(dir: &Path) -> Result<BTreeMap<i64, Entry>, String> {
    let unreadable = |error: &dyn std::fmt::Display| {
        format!(
            "failed to read the migrations in {}: {error}",
            dir.display()
        )
    };
    let migrator = Migrator::new(dir)
        .await
        .map_err(|error| unreadable(&error))?;
    let checksums: BTreeMap<i64, String> = migrator
        .iter()
        .filter(|migration| migration.migration_type.is_up_migration())
        .map(|migration| (migration.version, hex(&migration.checksum)))
        .collect();

    // sqlx doesn't keep the names.
    let mut names = Vec::new();
    for file in fs::read_dir(dir).map_err(|error| unreadable(&error))? {
        let file = file.map_err(|error| unreadable(&error))?;
        if file.path().is_file() {
            names.extend(up_name(&file.file_name().to_string_lossy()));
        }
    }
    names.sort();

    let mut migrations: BTreeMap<i64, Entry> = BTreeMap::new();
    let mut problems = Vec::new();
    for name in names {
        // sqlx runs no file it has no checksum for.
        let Some((version, checksum)) =
            version(&name).and_then(|version| Some((version, checksums.get(&version)?.clone())))
        else {
            continue;
        };
        if let Some(other) = migrations.get(&version) {
            problems.push(format!(
                "{} and {name} have the same number.\n\
                 Give the one that isn't on main a number above main's last one.",
                other.name,
            ));
            continue;
        }
        migrations.insert(
            version,
            Entry {
                name,
                version,
                checksum,
            },
        );
    }
    // Which of two files is the locked one is unclear, so any other check would mislead.
    if problems.is_empty() {
        Ok(migrations)
    } else {
        Err(problems.join("\n\n"))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The name an entry has for `file`, if it is an up migration.
fn up_name(file: &str) -> Option<String> {
    let stem = file.strip_suffix(".sql")?;
    if stem.ends_with(".down") {
        return None;
    }
    Some(stem.strip_suffix(".up").unwrap_or(stem).to_owned())
}

/// The number `name` starts with.
fn version(name: &str) -> Option<i64> {
    let (version, _) = name.split_once('_')?;
    version.parse().ok()
}

/// The lock file's entries, whose numbers go up.
fn parse(lock: &str) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = Vec::new();
    for line in lock.lines() {
        let entry = parse_line(line).ok_or_else(|| {
            format!(
                "{LOCK} has a line that isn't a migration's name and checksum: {line:?}\n\
                 After a merge conflict, take main's {LOCK} and lock your own migrations again."
            )
        })?;
        if let Some(last) = entries.last()
            && entry.version <= last.version
        {
            return Err(format!(
                "{LOCK} has {} after {}, but the numbers must go up.\n\
                 Take main's {LOCK}, number your own migrations above its last one, and lock them \
                 again.",
                entry.name, last.name,
            ));
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn parse_line(line: &str) -> Option<Entry> {
    // From the right, since a file's name may have a space.
    let (name, checksum) = line.rsplit_once(' ')?;
    let is_hex = !checksum.is_empty() && checksum.chars().all(|c| c.is_ascii_hexdigit());
    is_hex.then_some(Entry {
        name: name.to_owned(),
        version: version(name)?,
        checksum: checksum.to_owned(),
    })
}

/// The migrations in `files` to add to `locked`, in order, or every rule the files
/// break.
fn new_migrations(locked: &[Entry], mut files: BTreeMap<i64, Entry>) -> Result<Vec<Entry>, String> {
    let mut problems = Vec::new();

    for entry in locked {
        let (problem, restore) = match files.remove(&entry.version) {
            None => (
                "is locked, but its file is gone".to_owned(),
                "Restore the file.",
            ),
            Some(file) if file.name != entry.name => (
                format!("is locked, but its file is now {}", file.name),
                "Rename the file back.",
            ),
            Some(file) if file.checksum != entry.checksum => (
                "changed since it was locked".to_owned(),
                "Restore the file, and make the change in a new migration.",
            ),
            Some(_) => continue,
        };
        problems.push(format!(
            "{} {problem}.\n{restore}\n\
             If it was never on main, take main's {LOCK} instead and lock your migrations again.",
            entry.name,
        ));
    }

    if let Some(last) = locked.last() {
        for file in files.values().filter(|file| file.version < last.version) {
            problems.push(format!(
                "{} is new, but {} is already locked.\nGive it a number above {}.",
                file.name, last.name, last.version,
            ));
        }
    }

    if problems.is_empty() {
        Ok(files.into_values().collect())
    } else {
        Err(problems.join("\n\n"))
    }
}

/// The command that runs this test again and locks the new migrations.
fn update_command() -> String {
    let package = env::var("CARGO_PKG_NAME").unwrap_or_default();
    // The test runner names a test's thread after it.
    let thread = std::thread::current();
    let test = thread.name().unwrap_or_default();
    format!("{UPDATE}=1 cargo test -p {package} --all-features -- --exact {test}")
}

/// `lock` with a line for each of `new` at its end.
fn with_lines(mut lock: String, new: &[Entry]) -> String {
    if !lock.is_empty() && !lock.ends_with('\n') {
        lock.push('\n');
    }
    for Entry { name, checksum, .. } in new {
        lock.push_str(&format!("{name} {checksum}\n"));
    }
    lock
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
            check_dir(&project.dir(), true).await.unwrap();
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
            fs::read_to_string(self.dir().join(LOCK)).unwrap()
        }

        fn write_lock(&self, lock: &str) {
            fs::write(self.dir().join(LOCK), lock).unwrap();
        }

        /// The problem the check finds, the same when updating, which leaves the lock file
        /// alone.
        async fn problem(&self) -> String {
            let lock = self.lock();
            let problem = check_dir(&self.dir(), false).await.unwrap_err();
            check!(check_dir(&self.dir(), true).await == Err(problem.clone()));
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

        check!(check_dir(&project.dir(), false).await == Ok(()));
    }

    #[tokio::test]
    async fn the_checksum_is_the_sha_384_sqlx_records() {
        let project = Project::locked(&[("1_one.sql", "SELECT 1;")]).await;

        // printf 'SELECT 1;' | sha384sum
        check!(
            project.lock()
                == concat!(
                    "1_one ",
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

        let problem = check_dir(&project.dir(), false).await.unwrap_err();
        check!(
            problem.contains("migrations.lock: 0003_tags\n"),
            "{problem}"
        );
        check!(
            problem.ends_with(
                "UPDATE_MIGRATIONS_LOCK=1 cargo test -p uima-migrations-lock --all-features \
                 -- --exact \
                 tests::a_new_migration_fails_until_locked_at_the_end"
            ),
            "{problem}"
        );
        check!(project.lock() == before);

        check!(check_dir(&project.dir(), true).await == Ok(()));
        check!(check_dir(&project.dir(), false).await == Ok(()));
        let after = project.lock();
        assert!(let Some(added) = after.strip_prefix(&before));
        check!(added.starts_with("0003_tags "));
        check!(added.lines().count() == 1);
    }

    #[tokio::test]
    async fn locking_ends_a_last_line_that_has_no_newline() {
        let project = Project::locked(TWO).await;
        project.write_lock(project.lock().trim_end());
        project.write("0003_tags.sql", "CREATE TABLE tags ();");

        check!(check_dir(&project.dir(), true).await == Ok(()));
        check!(check_dir(&project.dir(), false).await == Ok(()));
        check!(project.lock().lines().count() == 3);
    }

    #[tokio::test]
    async fn a_locked_migration_cant_change_go_away_or_be_renamed() {
        let project = Project::locked(TWO).await;
        project.write("0001_users.sql", "CREATE TABLE users (id int);");
        let problem = project.problem().await;
        check!(
            problem.starts_with("0001_users changed since it was locked."),
            "{problem}"
        );
        check!(!problem.contains(UPDATE));

        // Every migration at fault is reported.
        project.remove("0002_posts.sql");
        let problem = project.problem().await;
        check!(problem.contains("0001_users changed"), "{problem}");
        check!(
            problem.contains("0002_posts is locked, but its file is gone."),
            "{problem}"
        );

        let project = Project::locked(TWO).await;
        project.remove("0002_posts.sql");
        project.write("0002_notes.sql", TWO[1].1);
        let problem = project.problem().await;
        check!(
            problem.starts_with("0002_posts is locked, but its file is now 0002_notes."),
            "{problem}"
        );
    }

    #[tokio::test]
    async fn a_migration_never_on_main_can_be_locked_again() {
        // Main has the first, and the branch changes a migration before its last one.
        let project = Project::locked(&TWO[..1]).await;
        let main = project.lock();
        project.write("0002_posts.sql", "");
        project.write("0003_tags.sql", "");
        check!(check_dir(&project.dir(), true).await == Ok(()));
        project.write("0002_posts.sql", "CREATE TABLE posts ();");
        let problem = project.problem().await;
        check!(problem.contains("take main's migrations.lock"), "{problem}");

        project.write_lock(&main);
        check!(check_dir(&project.dir(), true).await == Ok(()));
        check!(check_dir(&project.dir(), false).await == Ok(()));
    }

    #[tokio::test]
    async fn a_name_can_have_a_space() {
        let project = Project::locked(&[("1_two words.sql", "")]).await;

        check!(check_dir(&project.dir(), false).await == Ok(()));
        check!(project.lock().starts_with("1_two words "));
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
            problem.contains("0002_posts and 0002_tags have the same number."),
            "{problem}"
        );
        check!(
            problem.contains("0003_likes and 0003_tags have the same number."),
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
            problem.starts_with("2_tags is new, but 3_posts is already locked."),
            "{problem}"
        );
        check!(!problem.contains("4_likes"), "{problem}");
    }

    #[tokio::test]
    async fn a_malformed_lock_file_fails() {
        let project = Project::locked(TWO).await;
        let lock = project.lock();
        let (first, second) = lock.split_once('\n').unwrap();

        for line in [
            "<<<<<<< HEAD",
            "=======",
            "",
            "3_tags",
            "3_tags ",
            "3_tags xyz",
            "3 ab",
            "x_tags ab",
        ] {
            project.write_lock(&format!("{lock}{line}\n"));
            let problem = project.problem().await;
            check!(problem.contains(&format!("{line:?}")), "{problem}");
        }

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
    async fn a_lock_file_that_cant_be_read_fails() {
        let project = Project::locked(TWO).await;
        fs::write(project.dir().join(LOCK), [0xff]).unwrap();

        let problem = check_dir(&project.dir(), true).await.unwrap_err();
        check!(problem.starts_with("failed to read "), "{problem}");
    }

    #[tokio::test]
    async fn down_migrations_arent_checked() {
        let project = Project::locked(&[("1_users.up.sql", ""), ("1_users.down.sql", "")]).await;
        project.write("1_users.down.sql", "DROP TABLE users;");

        check!(check_dir(&project.dir(), false).await == Ok(()));
        check!(project.lock().lines().count() == 1);
    }

    #[tokio::test]
    async fn a_directory_that_isnt_there_fails() {
        let project = Project::locked(TWO).await;

        let problem = check_dir(&project.root.path().join("none"), true).await;
        check!(let Err(_) = problem);
    }

    #[tokio::test]
    #[should_panic = "0001_users changed since it was locked"]
    async fn check_migrations_lock_panics_with_the_problem() {
        let project = Project::locked(TWO).await;
        project.write("0001_users.sql", "");

        check_migrations_lock(project.dir()).await;
    }
}
