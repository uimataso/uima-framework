//! [`Transaction`], several writes to one resource that commit or roll back
//! together.

use std::ops::Deref;

use crate::Failure;

/// Several writes to one resource that commit or roll back together, such as a
/// database transaction.
///
/// The writes go through one context's ports. Writes to other systems can't join
/// one; record them as tasks in it instead.
///
/// Implementations roll back when dropped without [`commit`](Self::commit), so a
/// usecase that returns early with `?` leaves nothing behind.
///
/// A write cancelled after it was sent may still run, so roll back a transaction
/// whose write was cancelled instead of committing it.
pub trait Transaction: Send + Sync {
    /// Keeps every write made through it.
    ///
    /// When it fails or is cancelled, the writes may have been kept, so a caller that
    /// retries makes its writes safe to apply twice.
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] when the resource doesn't confirm the commit.
    fn commit(self) -> impl Future<Output = Result<(), Failure>> + Send;

    /// Discards every write made through it.
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] when the resource doesn't confirm the rollback.
    fn rollback(self) -> impl Future<Output = Result<(), Failure>> + Send;
}

/// A context that starts transactions.
///
/// Writes through the context itself run outside its transactions, so one made
/// while a transaction is open can wait on that transaction, such as on a row it
/// locked or the connection it holds. End the transaction first.
///
/// A usecase names the ports it writes through on the transaction as bounds on
/// `Tx`:
///
/// ```
/// use uima_core::HasTransaction;
/// # trait HasGroupRepo {}
/// # trait HasMemberRepo {}
///
/// async fn create_group<C>(ctx: &C) -> Result<(), uima_core::Failure>
/// where
///     C: HasTransaction<Tx: HasGroupRepo + HasMemberRepo>,
/// {
///     let tx = ctx.transaction("create group").await?;
///     // tx.group_repo().create(..), tx.member_repo().add(..)
///     tx.commit().await
/// }
/// ```
pub trait HasTransaction: Send + Sync {
    type Tx: Transaction;

    /// Starts a transaction.
    ///
    /// Adapters implement it; usecases call [`transaction`](Self::transaction).
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] when the resource can't start one.
    fn begin(&self) -> impl Future<Output = Result<Self::Tx, Failure>> + Send;

    /// Starts a transaction whose begin, commit and rollback errors name `operation`,
    /// such as `"create group"`.
    ///
    /// # Errors
    ///
    /// Fails as [`begin`](Self::begin) does, with a message naming `operation`.
    fn transaction(
        &self,
        operation: &'static str,
    ) -> impl Future<Output = Result<ScopedTransaction<Self::Tx>, Failure>> + Send {
        async move {
            let inner = self
                .begin()
                .await
                .map_err(|error| error.context(format!("failed to begin {operation}")))?;
            Ok(ScopedTransaction { inner, operation })
        }
    }
}

/// A transaction whose begin, commit and rollback errors name the operation it was
/// started for.
///
/// It reaches the transaction's ports through `Deref`.
#[derive(Debug)]
pub struct ScopedTransaction<T> {
    inner: T,
    operation: &'static str,
}

impl<T: Transaction> ScopedTransaction<T> {
    /// [`Transaction::commit`], with an error naming the operation.
    ///
    /// # Errors
    ///
    /// Fails with [`Transaction::commit`]'s [`Failure`], its message naming the
    /// operation.
    pub async fn commit(self) -> Result<(), Failure> {
        let operation = self.operation;
        self.inner
            .commit()
            .await
            .map_err(|error| error.context(format!("failed to commit {operation}")))
    }

    /// [`Transaction::rollback`], with an error naming the operation.
    ///
    /// # Errors
    ///
    /// Fails with [`Transaction::rollback`]'s [`Failure`], its message naming the
    /// operation.
    pub async fn rollback(self) -> Result<(), Failure> {
        let operation = self.operation;
        self.inner
            .rollback()
            .await
            .map_err(|error| error.context(format!("failed to roll back {operation}")))
    }
}

impl<T> Deref for ScopedTransaction<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

/// The cases a [`HasTransaction`] passes, run by each adapter on a context that
/// also implements [`Probe`](contract::Probe).
///
/// An adapter also runs [`concurrency`](contract::concurrency) and
/// [`concurrent_writes`](contract::concurrent_writes) when it passes what each
/// asks.
#[cfg(feature = "testing")]
pub mod contract {
    use uima_testing::{Cases, Report, check};

    use super::*;
    use crate::Uuid;

    /// Writes and finds a row by key, so a case can tell which writes a transaction
    /// kept.
    ///
    /// An adapter implements it for its context and its transaction, such as over a
    /// test table.
    pub trait Probe {
        /// Writes a row with `key`.
        ///
        /// # Errors
        ///
        /// Fails when a row with `key` is already there, or the write fails.
        fn write(&self, key: Uuid) -> impl Future<Output = anyhow::Result<()>> + Send;

        /// Whether a row with `key` is there.
        ///
        /// # Errors
        ///
        /// Fails when the read fails.
        fn exists(&self, key: Uuid) -> impl Future<Output = anyhow::Result<bool>> + Send;
    }

    /// Runs every case, each on its own context from `isolated`.
    ///
    /// # Panics
    ///
    /// When any case fails, once every case has run, listing each failed one.
    pub async fn run_all<C>(isolated: impl AsyncFn() -> C)
    where
        C: HasTransaction<Tx: Probe> + Probe,
    {
        report_all(isolated).await.assert_all_passed();
    }

    /// Runs every case as [`run_all`] does, and reports each one's outcome rather than
    /// failing.
    pub(crate) async fn report_all<C>(isolated: impl AsyncFn() -> C) -> Report
    where
        C: HasTransaction<Tx: Probe> + Probe,
    {
        let mut cases = Cases::new(&isolated);
        cases.run(commit_keeps_writes).await;
        cases.run(drop_without_commit_discards_writes).await;
        cases.run(rollback_discards_writes).await;
        cases
            .run(a_dropped_transactions_keys_are_writable_again)
            .await;
        cases
            .run(commit_after_a_failed_write_fails_or_keeps_the_writes)
            .await;
        cases.into_report()
    }

    async fn commit_keeps_writes<C>(ctx: &C) -> anyhow::Result<()>
    where
        C: HasTransaction<Tx: Probe> + Probe,
    {
        let key = Uuid::now_v7();
        let tx = ctx.transaction("contract").await?;
        tx.write(key).await?;
        tx.commit().await?;

        check!(ctx.exists(key).await?);
        Ok(())
    }

    async fn drop_without_commit_discards_writes<C>(ctx: &C) -> anyhow::Result<()>
    where
        C: HasTransaction<Tx: Probe> + Probe,
    {
        let key = Uuid::now_v7();
        let tx = ctx.transaction("contract").await?;
        tx.write(key).await?;
        drop(tx);

        check!(!ctx.exists(key).await?);
        Ok(())
    }

    async fn rollback_discards_writes<C>(ctx: &C) -> anyhow::Result<()>
    where
        C: HasTransaction<Tx: Probe> + Probe,
    {
        let key = Uuid::now_v7();
        let tx = ctx.transaction("contract").await?;
        tx.write(key).await?;
        tx.rollback().await?;

        check!(!ctx.exists(key).await?);
        ctx.write(key).await?;
        Ok(())
    }

    async fn a_dropped_transactions_keys_are_writable_again<C>(ctx: &C) -> anyhow::Result<()>
    where
        C: HasTransaction<Tx: Probe> + Probe,
    {
        let key = Uuid::now_v7();
        let tx = ctx.transaction("contract").await?;
        tx.write(key).await?;
        drop(tx);
        ctx.write(key).await?;

        check!(ctx.exists(key).await?);
        Ok(())
    }

    async fn commit_after_a_failed_write_fails_or_keeps_the_writes<C>(ctx: &C) -> anyhow::Result<()>
    where
        C: HasTransaction<Tx: Probe> + Probe,
    {
        let key = Uuid::now_v7();
        let tx = ctx.transaction("contract").await?;
        tx.write(key).await?;
        check!(tx.write(key).await.is_err());

        if tx.commit().await.is_ok() {
            check!(ctx.exists(key).await?);
        }
        Ok(())
    }

    /// Cases that look from outside at a transaction's writes before it commits, which
    /// only an adapter isolating them, such as a database, passes.
    pub mod concurrency {
        use uima_testing::{Cases, Report, check};

        use super::Probe;
        use crate::Uuid;
        use crate::transaction::HasTransaction;

        /// Runs every case, each on its own context from `isolated`.
        ///
        /// # Panics
        ///
        /// When any case fails, once every case has run, listing each failed one.
        pub async fn run_all<C>(isolated: impl AsyncFn() -> C)
        where
            C: HasTransaction<Tx: Probe> + Probe,
        {
            report_all(isolated).await.assert_all_passed();
        }

        /// Runs every case as [`run_all`] does, and reports each one's outcome rather than
        /// failing.
        pub(crate) async fn report_all<C>(isolated: impl AsyncFn() -> C) -> Report
        where
            C: HasTransaction<Tx: Probe> + Probe,
        {
            let mut cases = Cases::new(&isolated);
            cases.run(uncommitted_writes_are_unseen_outside).await;
            cases.into_report()
        }

        async fn uncommitted_writes_are_unseen_outside<C>(ctx: &C) -> anyhow::Result<()>
        where
            C: HasTransaction<Tx: Probe> + Probe,
        {
            let key = Uuid::now_v7();
            let tx = ctx.transaction("contract").await?;
            check!(!tx.exists(key).await?);
            tx.write(key).await?;

            check!(tx.exists(key).await?);
            check!(!ctx.exists(key).await?);
            tx.commit().await?;
            check!(ctx.exists(key).await?);
            Ok(())
        }
    }

    /// Cases that write outside a transaction, or in a second one, while one is open.
    ///
    /// Only an adapter whose transactions lock no more than the data they write passes
    /// them, such as Postgres with its row locks.
    pub mod concurrent_writes {
        use uima_testing::{Cases, Report, check};

        use super::Probe;
        use crate::Uuid;
        use crate::transaction::HasTransaction;

        /// Runs every case, each on its own context from `isolated`.
        ///
        /// # Panics
        ///
        /// When any case fails, once every case has run, listing each failed one.
        pub async fn run_all<C>(isolated: impl AsyncFn() -> C)
        where
            C: HasTransaction<Tx: Probe> + Probe,
        {
            report_all(isolated).await.assert_all_passed();
        }

        /// Runs every case as [`run_all`] does, and reports each one's outcome rather than
        /// failing.
        pub(crate) async fn report_all<C>(isolated: impl AsyncFn() -> C) -> Report
        where
            C: HasTransaction<Tx: Probe> + Probe,
        {
            let mut cases = Cases::new(&isolated);
            cases.run(rollback_keeps_writes_made_outside).await;
            cases.run(rollback_keeps_another_transactions_commit).await;
            cases.into_report()
        }

        async fn rollback_keeps_writes_made_outside<C>(ctx: &C) -> anyhow::Result<()>
        where
            C: HasTransaction<Tx: Probe> + Probe,
        {
            let (inside, outside) = (Uuid::now_v7(), Uuid::now_v7());
            let tx = ctx.transaction("contract").await?;
            tx.write(inside).await?;
            ctx.write(outside).await?;
            tx.rollback().await?;

            check!(!ctx.exists(inside).await?);
            check!(ctx.exists(outside).await?);
            Ok(())
        }

        async fn rollback_keeps_another_transactions_commit<C>(ctx: &C) -> anyhow::Result<()>
        where
            C: HasTransaction<Tx: Probe> + Probe,
        {
            let (ours, theirs) = (Uuid::now_v7(), Uuid::now_v7());
            let tx = ctx.transaction("contract").await?;
            tx.write(ours).await?;
            let other = ctx.transaction("contract").await?;
            other.write(theirs).await?;
            other.commit().await?;
            tx.rollback().await?;

            check!(!ctx.exists(ours).await?);
            check!(ctx.exists(theirs).await?);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;
    use crate::FailureKind;

    /// A context whose transactions fail with `begin` when starting and `end` when
    /// ending.
    #[derive(Debug)]
    struct Failing {
        begin: Option<FailureKind>,
        end: Option<FailureKind>,
    }

    #[derive(Debug)]
    struct FailingTx {
        end: Option<FailureKind>,
    }

    fn fail(kind: Option<FailureKind>) -> Result<(), Failure> {
        match kind {
            Some(kind) => Err(Failure::new(kind, anyhow::anyhow!("boom"))),
            None => Ok(()),
        }
    }

    impl HasTransaction for Failing {
        type Tx = FailingTx;

        async fn begin(&self) -> Result<FailingTx, Failure> {
            fail(self.begin)?;
            Ok(FailingTx { end: self.end })
        }
    }

    impl Transaction for FailingTx {
        async fn commit(self) -> Result<(), Failure> {
            fail(self.end)
        }

        async fn rollback(self) -> Result<(), Failure> {
            fail(self.end)
        }
    }

    #[tokio::test]
    async fn errors_name_the_operation_and_keep_their_kind() {
        let ctx = Failing {
            begin: Some(FailureKind::Timeout),
            end: None,
        };
        let error = ctx.transaction("create group").await.unwrap_err();
        check!(error.to_string() == "failed to begin create group");
        check!(error.kind() == FailureKind::Timeout);

        let ctx = Failing {
            begin: None,
            end: Some(FailureKind::Conflict),
        };
        let error = ctx
            .transaction("create group")
            .await
            .unwrap()
            .commit()
            .await
            .unwrap_err();
        check!(error.to_string() == "failed to commit create group");
        check!(error.kind() == FailureKind::Conflict);

        let error = ctx
            .transaction("create group")
            .await
            .unwrap()
            .rollback()
            .await
            .unwrap_err();
        check!(error.to_string() == "failed to roll back create group");
        check!(error.kind() == FailureKind::Conflict);
    }

    /// The contract against a transaction in memory, whole or broken one way.
    #[cfg(feature = "testing")]
    mod with_the_contract {
        use std::collections::HashSet;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        use uima_testing::check;

        use super::*;
        use crate::Uuid;
        use crate::transaction::contract::{self, Probe, concurrency, concurrent_writes};

        /// One way a transaction breaks its contract.
        #[derive(Debug, Clone, Copy)]
        enum Break {
            CommitDiscards,
            RollbackKeeps,
            RollbackLocks,
            DropKeeps,
            DropLocks,
            FailedWriteDiscards,
        }

        /// Rows in memory.
        ///
        /// A transaction writes through to them and puts back the rows it started from
        /// unless committed, so it doesn't isolate its writes; `breaks` breaks it one more
        /// way.
        #[derive(Default, Clone)]
        struct Memory {
            rows: Arc<Mutex<HashSet<Uuid>>>,
            /// Keys an ended transaction still holds.
            locked: Arc<Mutex<HashSet<Uuid>>>,
            breaks: Option<Break>,
        }

        struct MemoryTx {
            memory: Memory,
            start: Option<HashSet<Uuid>>,
            written: Mutex<Vec<Uuid>>,
            failed: AtomicBool,
        }

        impl Probe for Memory {
            async fn write(&self, key: Uuid) -> anyhow::Result<()> {
                anyhow::ensure!(
                    !self.locked.lock().unwrap().contains(&key),
                    "{key} is locked"
                );
                anyhow::ensure!(
                    self.rows.lock().unwrap().insert(key),
                    "{key} is already there"
                );
                Ok(())
            }

            async fn exists(&self, key: Uuid) -> anyhow::Result<bool> {
                Ok(self.rows.lock().unwrap().contains(&key))
            }
        }

        impl Probe for MemoryTx {
            async fn write(&self, key: Uuid) -> anyhow::Result<()> {
                let written = self.memory.write(key).await;
                match written {
                    Ok(()) => self.written.lock().unwrap().push(key),
                    Err(_) => self.failed.store(true, Ordering::Relaxed),
                }
                written
            }

            async fn exists(&self, key: Uuid) -> anyhow::Result<bool> {
                self.memory.exists(key).await
            }
        }

        impl HasTransaction for Memory {
            type Tx = MemoryTx;

            async fn begin(&self) -> Result<MemoryTx, Failure> {
                Ok(MemoryTx {
                    memory: self.clone(),
                    start: Some(self.rows.lock().unwrap().clone()),
                    written: Mutex::default(),
                    failed: AtomicBool::new(false),
                })
            }
        }

        impl MemoryTx {
            fn put_back(&mut self) {
                if let Some(start) = self.start.take() {
                    *self.memory.rows.lock().unwrap() = start;
                }
            }

            /// Keeps the keys it wrote locked after it ends.
            fn lock_written(&self) {
                let written = self.written.lock().unwrap();
                self.memory.locked.lock().unwrap().extend(written.iter());
            }
        }

        impl Transaction for MemoryTx {
            async fn commit(mut self) -> Result<(), Failure> {
                let failed = self.failed.load(Ordering::Relaxed);
                if matches!(self.memory.breaks, Some(Break::CommitDiscards))
                    || matches!(self.memory.breaks, Some(Break::FailedWriteDiscards)) && failed
                {
                    self.put_back();
                }
                self.start = None;
                Ok(())
            }

            async fn rollback(mut self) -> Result<(), Failure> {
                if !matches!(self.memory.breaks, Some(Break::RollbackKeeps)) {
                    self.put_back();
                }
                if matches!(self.memory.breaks, Some(Break::RollbackLocks)) {
                    self.lock_written();
                }
                self.start = None;
                Ok(())
            }
        }

        impl Drop for MemoryTx {
            fn drop(&mut self) {
                if self.start.is_none() || matches!(self.memory.breaks, Some(Break::DropKeeps)) {
                    return;
                }
                self.put_back();
                if matches!(self.memory.breaks, Some(Break::DropLocks)) {
                    self.lock_written();
                }
            }
        }

        impl Break {
            /// Every way a transaction breaks.
            const ALL: &[Self] = &[
                Break::CommitDiscards,
                Break::RollbackKeeps,
                Break::RollbackLocks,
                Break::DropKeeps,
                Break::DropLocks,
                Break::FailedWriteDiscards,
            ];

            /// The contract cases this break fails, in the order they run.
            fn fails(self) -> &'static [&'static str] {
                match self {
                    Self::CommitDiscards => &[
                        "commit_keeps_writes",
                        "commit_after_a_failed_write_fails_or_keeps_the_writes",
                    ],
                    Self::RollbackKeeps | Self::RollbackLocks => &["rollback_discards_writes"],
                    Self::DropKeeps => &[
                        "drop_without_commit_discards_writes",
                        "a_dropped_transactions_keys_are_writable_again",
                    ],
                    Self::DropLocks => &["a_dropped_transactions_keys_are_writable_again"],
                    Self::FailedWriteDiscards => {
                        &["commit_after_a_failed_write_fails_or_keeps_the_writes"]
                    }
                }
            }
        }

        #[tokio::test]
        async fn a_whole_transaction_passes() {
            contract::run_all(async || Memory::default()).await;
        }

        #[tokio::test]
        async fn the_contract_fails_each_broken_transaction_in_the_cases_it_breaks() {
            for &breaks in Break::ALL {
                let report = contract::report_all(async move || Memory {
                    breaks: Some(breaks),
                    ..Memory::default()
                })
                .await;

                check!(report.failed() == breaks.fails(), "{breaks:?}: {report:?}");
            }
        }

        // A transaction in memory writes through, so it fails every isolation case.
        #[tokio::test]
        async fn transactions_writing_through_fail_every_isolation_case() {
            let report = concurrency::report_all(async || Memory::default()).await;
            check!(
                report.failed() == ["uncommitted_writes_are_unseen_outside"],
                "{report:?}"
            );

            let report = concurrent_writes::report_all(async || Memory::default()).await;
            check!(
                report.failed()
                    == [
                        "rollback_keeps_writes_made_outside",
                        "rollback_keeps_another_transactions_commit",
                    ],
                "{report:?}"
            );
        }

        #[tokio::test]
        async fn each_run_all_panics_on_what_it_fails() {
            let ran = tokio::spawn(contract::run_all(async || Memory {
                breaks: Some(Break::ALL[0]),
                ..Memory::default()
            }))
            .await;
            check!(ran.is_err_and(|error| error.is_panic()));

            let ran = tokio::spawn(concurrency::run_all(async || Memory::default())).await;
            check!(ran.is_err_and(|error| error.is_panic()));

            let ran = tokio::spawn(concurrent_writes::run_all(async || Memory::default())).await;
            check!(ran.is_err_and(|error| error.is_panic()));
        }
    }

    #[test]
    fn a_generic_usecase_is_send() {
        fn is_send(_: impl Future + Send) {}
        fn usecase<C: HasTransaction>(ctx: &C) {
            is_send(async {
                let tx = ctx.transaction("create group").await?;
                let reached = &*tx;
                std::future::ready(()).await;
                let _ = reached;
                tx.commit().await
            });
            is_send(async { ctx.transaction("create group").await?.rollback().await });
        }
        usecase(&Failing {
            begin: None,
            end: None,
        });
    }

    #[tokio::test]
    async fn a_scoped_transaction_reaches_the_inner_one() {
        let ctx = Failing {
            begin: None,
            end: Some(FailureKind::Other),
        };
        let tx = ctx.transaction("create group").await.unwrap();

        check!(tx.end == Some(FailureKind::Other));
    }
}
