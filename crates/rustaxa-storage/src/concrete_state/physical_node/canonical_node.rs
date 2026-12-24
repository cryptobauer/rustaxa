//! Reconstructs canonical trie encodings from physical nodes. Cached siblings can
//! reduce work, but the requested key still needs a proof in the current view.

use super::super::witness_rlp;
use super::*;

impl TrieSchema {
    pub(in crate::concrete_state) fn canonical_leaf(
        self,
        compact: &[u8],
        value: &[u8],
    ) -> Result<Vec<u8>, ConcreteReadError> {
        use witness_rlp::Part;
        let commitment = match self {
            TrieSchema::Account => physical_account_commitment_rlp(value)?,
            TrieSchema::Storage => witness_rlp::data(value)?,
        };
        witness_rlp::list(&[Part::Data(compact), Part::Data(&commitment)])
    }
}

impl<S: PhysicalTrieStore, F: Fn([u8; 32]) -> [u8; 32] + Copy> Context<'_, S, F> {
    pub(super) fn branch<'raw>(
        &self,
        rlp: &Rlp<'raw>,
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
        fields: Option<&[&'raw [u8]; 16]>,
    ) -> Result<VerifiedNode<'raw>, ConcreteReadError> {
        if prefix.len() >= 64 {
            return Err(corrupt("physical branch extends past a complete key"));
        }
        let selected = follows_target.then(|| self.target[prefix.len()]);
        // An account cache needs each unopened sibling reference. Without
        // it, all 16 exact references share the same child depth check.
        if self.account_cache.is_none()
            && let Some(branch) = witness_rlp::HashBranch::parse(rlp)
        {
            let mut path = [0; 64];
            path[..prefix.len()].copy_from_slice(prefix);
            let child_prefix = &mut path[..prefix.len() + 1];
            Self::check_depth(child_prefix, depth + 1)?;
            let proof = if let Some(nibble) = selected {
                child_prefix[prefix.len()] = nibble;
                match branch.children[usize::from(nibble)] {
                    Some(hash) => self.verify_child(*hash, child_prefix, depth + 2)?,
                    None => Some(PathProof::NonMember),
                }
            } else {
                None
            };
            return Ok(VerifiedNode {
                canonical: branch.canonical()?.into(),
                proof,
            });
        }
        let cached = self.account_cache.map(|cache| {
            let mut position = BranchPosition {
                prefix: [0; 64],
                length: prefix.len(),
                depth,
            };
            position.prefix[..prefix.len()].copy_from_slice(prefix);
            (cache, position)
        });
        // Cached siblings already passed canonical reconstruction in this read view.
        // The selected child still proves membership or non-membership for this key.
        if let Some((cache, position)) = &cached
            && let Some(branch) = cache.branch(position, rlp.as_raw())
        {
            if let Some(nibble) = selected {
                let mut child_prefix = [0; 64];
                child_prefix[..prefix.len()].copy_from_slice(prefix);
                child_prefix[prefix.len()] = nibble;
                let child = self.child(
                    rlp.at(usize::from(nibble)).map_err(corrupt)?.as_raw(),
                    &child_prefix[..prefix.len() + 1],
                    true,
                    depth + 1,
                )?;
                let prior = Rlp::new(&branch.canonical);
                if child
                    .canonical
                    .matches(prior.at(usize::from(nibble)).map_err(corrupt)?.as_raw())
                {
                    transaction_batch::proof_reused();
                    return Ok(VerifiedNode {
                        canonical: self.copy(&branch.canonical)?.into(),
                        proof: child.proof,
                    });
                }
                cache.discard_pending();
            } else {
                transaction_batch::proof_reused();
                return Ok(VerifiedNode {
                    canonical: self.copy(&branch.canonical)?.into(),
                    proof: None,
                });
            }
        }
        let mut children: [Canonical<'_>; 16] =
            std::array::from_fn(|_| Canonical::Raw(Cow::Borrowed(&[0x80])));
        let mut proof = None;
        let mut child_prefix = [0; 64];
        child_prefix[..prefix.len()].copy_from_slice(prefix);
        for (nibble, slot) in (0_u8..).zip(&mut children) {
            let raw = match &fields {
                Some(fields) => fields[usize::from(nibble)],
                None => rlp.at(usize::from(nibble)).map_err(corrupt)?.as_raw(),
            };
            let child_follows = selected == Some(nibble);
            // Only these exact RLP fields are already canonical. An account proof
            // cache also records unopened hash references, so let it see those.
            if !child_follows
                && (raw == [0x80]
                    || (self.account_cache.is_none() && raw.len() == 33 && raw[0] == 0xa0))
            {
                Self::check_depth(&child_prefix[..prefix.len() + 1], depth + 1)?;
                *slot = Canonical::Raw(Cow::Borrowed(raw));
                continue;
            }
            child_prefix[prefix.len()] = nibble;
            let mut child = self.child(
                raw,
                &child_prefix[..prefix.len() + 1],
                child_follows,
                depth + 1,
            )?;
            if child_follows {
                proof = child.proof.take();
            }
            *slot = child.canonical;
        }
        use witness_rlp::Part;
        let parts: [Part<'_>; 17] = std::array::from_fn(|i| {
            if i == 16 {
                Part::Data(&[])
            } else {
                children[i].part()
            }
        });
        let canonical = witness_rlp::list(&parts)?;
        if let Some((cache, position)) = cached {
            cache.remember_branch(position, rlp.as_raw(), &canonical);
        }
        Ok(VerifiedNode {
            canonical: canonical.into(),
            proof,
        })
    }

    fn canonical_leaf(
        &self,
        compact: &[u8],
        value: &[u8],
        hint: Option<[u8; 32]>,
    ) -> Result<Canonical<'static>, ConcreteReadError> {
        if let Some((cache, expected)) = self.projection_branches.zip(hint) {
            let (inline, hash) = cache.account_leaf(compact, value)?;
            if hash != expected {
                return Err(corrupt("physical leaf hash hint does not match its value"));
            }
            if let Some(bytes) = inline {
                return Ok(bytes.into());
            }
            #[cfg(test)]
            cache.leaf_hits.set(cache.leaf_hits.get() + 1);
            return Ok(Canonical::Hash(hash));
        }
        let canonical = self.schema.canonical_leaf(compact, value)?;
        if let Some(hash) = hint
            && self.hash(&canonical) != hash
        {
            return Err(corrupt("physical leaf hash hint does not match its value"));
        }
        Ok(canonical.into())
    }

    pub(super) fn checked_leaf<'b>(
        &self,
        key: [u8; 32],
        compact: &[u8],
        follows_target: bool,
        remember: Option<(&[u8], &[u8])>,
        content: impl FnOnce() -> Result<&'b [u8], ConcreteReadError>,
    ) -> Result<VerifiedNode<'static>, ConcreteReadError> {
        let value_prefix = (self.value_prefix)(key);
        let cached = self
            .account_cache
            .and_then(|cache| cache.member(value_prefix));
        let from_store = cached.is_none();
        let version =
            super::super::codec::versioned_key(value_prefix, self.store.identity().period);
        let value = match cached {
            Some(value) => Cow::Owned(value),
            None => self
                .store
                .proof_value(self.value_column, &version)?
                .ok_or_else(|| ConcreteReadError::HistoryUnavailable(self.store.identity()))?,
        };
        if value.is_empty() {
            return Err(corrupt("physical trie references a tombstoned value"));
        }
        let content = content()?;
        if !content.is_empty() && content.len() != 32 && content.len() > 8 {
            return Err(corrupt("physical leaf has invalid inline value width"));
        }
        if !content.is_empty() && content.len() <= 8 && content != value.as_ref() {
            return Err(corrupt("physical inline leaf and versioned value differ"));
        }
        let hint: Option<[u8; 32]> = content.try_into().ok();
        let canonical = self.canonical_leaf(compact, &value, hint)?;
        if let Some((raw, prefix)) = remember
            && let Some((cache, hash)) = self.projection_branches.zip(hint)
        {
            cache.remember_leaf(raw, prefix, key, compact, hash);
        }
        // The enclosing proof authenticates these bytes up to the pinned root.
        // A sibling behind an unopened hash reference never reaches this point.
        if from_store && let Some(cache) = self.account_cache {
            cache.stage_member(value_prefix, &value);
        }
        let exact_target = follows_target && key == nibbles_to_bytes(&self.target)?;
        Ok(VerifiedNode {
            canonical,
            proof: if follows_target {
                Some(if exact_target {
                    PathProof::Member(value.into_owned())
                } else {
                    PathProof::NonMember
                })
            } else {
                None
            },
        })
    }
    pub(super) fn short<'raw>(
        &self,
        rlp: &Rlp<'raw>,
        prefix: &[u8],
        follows_target: bool,
        depth: usize,
    ) -> Result<VerifiedNode<'raw>, ConcreteReadError> {
        let count = rlp.item_count().map_err(corrupt)?;
        let compact = rlp.at(0).map_err(corrupt)?.data().map_err(corrupt)?;
        let (terminal, part_len) = compact_shape(compact)?;
        let length = prefix
            .len()
            .checked_add(part_len)
            .ok_or_else(|| corrupt("physical key width overflow"))?;
        if length > 64 {
            return Err(corrupt("physical short-node key exceeds 32 bytes"));
        }
        use witness_rlp::Part;
        if terminal {
            if length != 64 {
                return Err(corrupt("physical leaf key is not 32 bytes"));
            }
            let key = leaf_key(prefix, compact)?;
            return self.checked_leaf(
                key,
                compact,
                follows_target,
                Some((rlp.as_raw(), prefix)),
                || {
                    if count == 2 {
                        rlp.at(1).map_err(corrupt)?.data().map_err(corrupt)
                    } else {
                        Ok(&[])
                    }
                },
            );
        }
        if count != 2 {
            return Err(corrupt("physical extension node has no child"));
        }
        let mut leaf_path = [0_u8; 64];
        leaf_path[..prefix.len()].copy_from_slice(prefix);
        let part = &mut leaf_path[prefix.len()..length];
        let offset = part_len % 2;
        if offset != 0 {
            part[0] = compact[0] & 15;
        }
        for (pair, b) in part[offset..]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(&compact[1..])
        {
            *pair = [b >> 4, b & 15];
        }
        let matches = self.target[prefix.len()..].starts_with(part);
        let child = self.child(
            rlp.at(1).map_err(corrupt)?.as_raw(),
            &leaf_path[..length],
            follows_target && matches,
            depth + 1,
        )?;
        Ok(VerifiedNode {
            canonical: witness_rlp::list(&[Part::Data(compact), child.canonical.part()])?.into(),
            proof: if follows_target && !matches {
                Some(PathProof::NonMember)
            } else {
                child.proof
            },
        })
    }
}
