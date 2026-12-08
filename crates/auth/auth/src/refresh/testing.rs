//! Test helpers for code that issues refresh tokens.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use uima_core::PortResult;
use uima_time::jiff::Timestamp;

use super::{FamilyUid, TokenHash};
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
    /// The family to write to at `generation`, unless it moved on, was revoked or is gone.
    fn at(&mut self, family: FamilyUid, generation: u32) -> Option<&mut Family> {
        self.families
            .get_mut(&family)
            .filter(|family| family.generation == generation && family.revoked_at.is_none())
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
                revoked_at: None,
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

    async fn revoke(&self, family: FamilyUid, at: Timestamp) -> PortResult<()> {
        if let Some(family) = self.kept().families.get_mut(&family) {
            family.revoked_at.get_or_insert(at);
        }
        Ok(())
    }

    async fn revoke_subject(&self, subject: &str, at: Timestamp) -> PortResult<u64> {
        let mut revoked = 0;
        for family in self.kept().families.values_mut() {
            if family.subject == subject && family.revoked_at.is_none() {
                family.revoked_at = Some(at);
                revoked += 1;
            }
        }
        Ok(revoked)
    }

    async fn purge(&self, now: Timestamp) -> PortResult<u64> {
        let mut kept = self.kept();
        let before = kept.families.len();
        kept.families.retain(|_, family| {
            family.revoked_at.is_none_or(|at| at > now)
                && family.idle_expires_at > now
                && family.expires_at > now
        });
        let Kept { families, tokens } = &mut *kept;
        tokens.retain(|_, (family, _)| families.contains_key(family));
        Ok((before - families.len()) as u64)
    }
}
