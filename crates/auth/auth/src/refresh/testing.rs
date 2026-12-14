//! Test helpers for code that issues refresh tokens.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uima_core::PortResult;
use uima_time::jiff::Timestamp;

use super::{FamilyUid, Subject, TokenHash};
use crate::refresh::{Family, Found, NewFamily, RefreshTokenStore, Rotation, Written};

/// A [`RefreshTokenStore`] in memory, whose clones share their sign-ins.
#[derive(Debug, Clone, Default)]
pub struct MemoryRefreshTokenStore {
    kept: Arc<Mutex<Kept>>,
}

#[derive(Debug, Default)]
struct Kept {
    families: HashMap<FamilyUid, Family>,
    /// Each token's family and generation.
    tokens: HashMap<TokenHash, (FamilyUid, u32)>,
}

impl MemoryRefreshTokenStore {
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().expect("a store's lock isn't poisoned")
    }
}

impl Kept {
    /// The family to write to at `generation`, unless it moved on or is gone.
    fn at(&mut self, family: FamilyUid, generation: u32) -> Option<&mut Family> {
        self.families
            .get_mut(&family)
            .filter(|family| family.generation == generation)
    }

    /// Deletes each family `ended` gives true for, with its tokens, and gives how many.
    fn delete(&mut self, ended: impl Fn(&Family) -> bool) -> u64 {
        let before = self.families.len();
        self.families.retain(|_, family| !ended(family));
        let Self { families, tokens } = self;
        tokens.retain(|_, (family, _)| families.contains_key(family));
        (before - families.len()) as u64
    }
}

impl RefreshTokenStore for MemoryRefreshTokenStore {
    async fn create(&self, family: &NewFamily, token: &TokenHash) -> PortResult<()> {
        let mut kept = self.kept();
        kept.families.insert(
            family.uid,
            Family {
                uid: family.uid,
                subject: family.subject.clone(),
                generation: 0,
                rotated_at: family.created_at,
                idle_expires_at: family.idle_expires_at,
                expires_at: family.expires_at,
            },
        );
        kept.tokens.insert(*token, (family.uid, 0));
        Ok(())
    }

    async fn find(&self, token: &TokenHash) -> PortResult<Option<Found>> {
        let kept = self.kept();
        let found = kept.tokens.get(token).and_then(|&(family, generation)| {
            let family = kept.families.get(&family)?.clone();
            Some(Found { family, generation })
        });
        Ok(found)
    }

    async fn rotate(&self, rotation: &Rotation) -> PortResult<Written> {
        let mut kept = self.kept();
        let Some(family) = kept.at(rotation.family, rotation.from) else {
            return Ok(Written::Stale);
        };
        family.generation += 1;
        family.rotated_at = rotation.at;
        family.idle_expires_at = rotation.idle_expires_at;
        let generation = family.generation;
        kept.tokens
            .insert(rotation.token, (rotation.family, generation));
        Ok(Written::Done)
    }

    async fn add(
        &self,
        family: FamilyUid,
        generation: u32,
        token: &TokenHash,
    ) -> PortResult<Written> {
        let mut kept = self.kept();
        if kept.at(family, generation).is_none() {
            return Ok(Written::Stale);
        }
        kept.tokens.insert(*token, (family, generation));
        Ok(Written::Done)
    }

    async fn revoke(&self, family: FamilyUid) -> PortResult<()> {
        self.kept().delete(|kept| kept.uid == family);
        Ok(())
    }

    async fn revoke_subject(&self, subject: &Subject) -> PortResult<u64> {
        Ok(self.kept().delete(|family| family.subject == *subject))
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        // One at a time, as a caller must go on until none is left.
        let mut kept = self.kept();
        let ended = kept
            .families
            .values()
            .find(|family| {
                family.idle_expires_at <= now || family.expires_at.is_some_and(|at| at <= now)
            })
            .map(|family| family.uid);
        Ok(kept.delete(|family| Some(family.uid) == ended))
    }
}
