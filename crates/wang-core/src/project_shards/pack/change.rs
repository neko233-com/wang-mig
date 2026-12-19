//! Deterministic asset invalidation between two admitted pack descriptors.

use super::{AssetFingerprint, AssetId, GroupId, GroupRecord, PackDescriptor};
use std::{cmp::Ordering, io, iter::FusedIterator};

/// Exact declared content and its indexed position in one stable group.
/// This is metadata, not proof that the corresponding shard is on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceAssetState {
    pub fingerprint: AssetFingerprint,
    pub group: GroupId,
    pub offset_in_group: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceAssetChange {
    Added(ResourceAssetState),
    Removed(ResourceAssetState),
    Modified { before: ResourceAssetState, after: ResourceAssetState },
}

impl ResourceAssetChange {
    pub fn id(self) -> AssetId {
        match self {
            Self::Added(state) | Self::Removed(state) | Self::Modified { after: state, .. } => state.fingerprint.id,
        }
    }

    /// Addition and removal both invalidate a cached resource's availability.
    /// Pure placement changes can reuse content cached by exact asset fingerprint.
    pub fn content_or_availability_changed(self) -> bool {
        match self {
            Self::Added(_) | Self::Removed(_) => true,
            Self::Modified { before, after } => before.fingerprint != after.fingerprint,
        }
    }
}

/// Sorted merge of two already validated, immutable descriptors. One cursor
/// per input, no per-asset index or result allocation. The iterator does not
/// read shards or make a persisted selector current.
pub struct ResourceAssetChanges<'a> {
    previous: Assets<'a>,
    next: Assets<'a>,
}

impl PackDescriptor {
    /// Compare declared availability, fingerprints and stable group placement
    /// with a newer descriptor in the same namespace. This doesn't compare
    /// group ordinals or whole-shard IDs for asset invalidation: those may
    /// change even when the asset bytes and its group-relative offset do not.
    pub fn resource_changes_to<'a>(&'a self, next: &'a Self) -> io::Result<ResourceAssetChanges<'a>> {
        if self.namespace != next.namespace {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "resource asset changes require one exact shared namespace"));
        }
        let (previous, next) = if self.digest == next.digest {
            (&[][..], &[][..])
        } else {
            (self.groups.as_slice(), next.groups.as_slice())
        };
        Ok(ResourceAssetChanges { previous: Assets::new(previous), next: Assets::new(next) })
    }
}

impl Iterator for ResourceAssetChanges<'_> {
    type Item = ResourceAssetChange;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match (self.previous.peek(), self.next.peek()) {
                (None, None) => return None,
                (Some(old), None) => {
                    self.previous.advance(old);
                    return Some(ResourceAssetChange::Removed(old));
                }
                (None, Some(new)) => {
                    self.next.advance(new);
                    return Some(ResourceAssetChange::Added(new));
                }
                (Some(old), Some(new)) => match old.fingerprint.id.cmp(&new.fingerprint.id) {
                    Ordering::Less => {
                        self.previous.advance(old);
                        return Some(ResourceAssetChange::Removed(old));
                    }
                    Ordering::Greater => {
                        self.next.advance(new);
                        return Some(ResourceAssetChange::Added(new));
                    }
                    Ordering::Equal => {
                        self.previous.advance(old);
                        self.next.advance(new);
                        if old != new {
                            return Some(ResourceAssetChange::Modified { before: old, after: new });
                        }
                    }
                },
            }
        }
    }
}

impl FusedIterator for ResourceAssetChanges<'_> {}

struct Assets<'a> {
    groups: &'a [GroupRecord],
    group: usize,
    asset: usize,
    offset: u64,
}

impl<'a> Assets<'a> {
    fn new(groups: &'a [GroupRecord]) -> Self { Self { groups, group: 0, asset: 0, offset: 0 } }

    fn peek(&self) -> Option<ResourceAssetState> {
        let group = self.groups.get(self.group)?;
        Some(ResourceAssetState {
            fingerprint: group.assets[self.asset],
            group: group.id,
            offset_in_group: self.offset,
        })
    }

    fn advance(&mut self, current: ResourceAssetState) {
        self.asset += 1;
        if self.asset == self.groups[self.group].assets.len() {
            self.group += 1;
            self.asset = 0;
            self.offset = 0;
        } else {
            // Pack preparation and V2 admission both check the entire group
            // sum before a descriptor exists. This is a prefix of that sum.
            self.offset = self.offset.checked_add(current.fingerprint.len)
                .expect("validated resource group prefix");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_shards::pack::{
        encode_reuse_receipt, finish, open_reuse_receipt, PackStats, ShardObject,
    };

    fn fp(id: u8, len: u64, digest: u8) -> AssetFingerprint {
        AssetFingerprint { id: [id; 16], len, digest: [digest; 32] }
    }

    fn group(id: u8, shard_digest: u8, assets: &[AssetFingerprint]) -> GroupRecord {
        GroupRecord {
            id: [id; 16],
            assets: assets.to_vec(),
            object: ShardObject { digest: [shard_digest; 32], len: assets.iter().map(|asset| asset.len).sum() },
        }
    }

    fn checked(ns: &str, groups: Vec<GroupRecord>) -> PackDescriptor {
        let descriptor = finish(ns, groups, PackStats::default()).unwrap().descriptor;
        let receipt = encode_reuse_receipt(&descriptor);
        open_reuse_receipt(ns, receipt.sha256(), receipt.bytes()).unwrap()
    }

    #[test]
    fn resource_asset_changes_distinguish_content_from_relocation_without_dirtying_peers() {
        const NS: &str = "studio.game";
        let stable = fp(1, 2, 11);
        let middle = fp(3, 3, 13);
        let growing = fp(2, 2, 12);
        let peer = fp(8, 4, 18);
        let old = checked(NS, vec![group(1, 21, &[stable, growing, middle]), group(2, 22, &[peer])]);
        let new = checked(NS, vec![group(1, 23, &[stable, fp(2, 3, 24), middle]), group(2, 22, &[peer])]);
        let mut changes = old.resource_changes_to(&new).unwrap();

        let changed = changes.next().unwrap();
        assert_eq!(changed.id(), [2; 16]);
        assert!(changed.content_or_availability_changed());
        let moved = changes.next().unwrap();
        let ResourceAssetChange::Modified { before, after } = moved else { panic!("expected relocation") };
        assert_eq!(moved.id(), [3; 16]);
        assert!(!moved.content_or_availability_changed());
        assert_eq!((before.offset_in_group, after.offset_in_group), (4, 5));
        assert_eq!(changes.next(), None);
        assert_eq!(changes.next(), None);
        assert_eq!(new.resource_changes_to(&new).unwrap().next(), None);
    }

    #[test]
    fn resource_asset_changes_sort_add_remove_and_group_moves_and_refuse_foreign_scope() {
        let a = fp(1, 1, 11);
        let b = fp(2, 2u64 << 40, 12);
        let c = fp(3, 3, 13);
        let old = checked("studio.game", vec![group(1, 21, &[a]), group(2, 22, &[b])]);
        let new = checked("studio.game", vec![group(3, 22, &[b]), group(4, 24, &[c])]);
        let foreign = checked("studio.other", vec![group(3, 22, &[b])]);
        let mut changes = old.resource_changes_to(&new).unwrap();
        assert!(matches!(changes.next(), Some(ResourceAssetChange::Removed(state)) if state.fingerprint == a));
        let moved = changes.next().unwrap();
        let ResourceAssetChange::Modified { before, after } = moved else { panic!("expected group move") };
        assert_eq!((before.group, after.group), ([2; 16], [3; 16]));
        assert_eq!((before.offset_in_group, after.offset_in_group), (0, 0));
        assert_eq!(moved.id(), [2; 16]);
        assert!(!moved.content_or_availability_changed());
        assert!(matches!(changes.next(), Some(ResourceAssetChange::Added(state)) if state.fingerprint == c));
        assert!(changes.next().is_none());
        assert_eq!(old.resource_changes_to(&foreign).err().unwrap().kind(), io::ErrorKind::InvalidData);
    }
}
