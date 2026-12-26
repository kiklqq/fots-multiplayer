//! Per-category thread-local RAII echo suppression (`SuppressGuard`) and deferred Unity
//! destruction tracking (`PendingDestroySet`).

use core::cell::RefCell;
use std::collections::HashSet;

/// Gameplay replication category guarded against local hook echo during remote state apply.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum SuppressCategory {
    Doors = 0,
    Elevators = 1,
    Items = 2,
    Appearance = 3,
    Transforms = 4,
    Vitals = 5,
    Speech = 6,
    Anim = 7,
}

const CATEGORY_COUNT: usize = 8;

thread_local! {
    static SUPPRESS_DEPTHS: RefCell<[u32; CATEGORY_COUNT]> = const { RefCell::new([0; CATEGORY_COUNT]) };
}

/// Panic-safe RAII guard suppressing hook echo for a single [`SuppressCategory`] on the current thread.
///
/// Supports arbitrary nesting: hooks remain suppressed until the outermost guard for that category drops.
#[derive(Debug)]
pub struct SuppressGuard {
    category: SuppressCategory,
}

impl SuppressGuard {
    /// Enter suppression for `category` on the current thread.
    #[inline]
    pub fn enter(category: SuppressCategory) -> Self {
        SUPPRESS_DEPTHS.with(|depths| {
            let mut d = depths.borrow_mut();
            let slot = &mut d[category as usize];
            *slot = slot.saturating_add(1);
        });
        Self { category }
    }

    #[inline]
    pub fn category(&self) -> SuppressCategory {
        self.category
    }
}

impl Drop for SuppressGuard {
    #[inline]
    fn drop(&mut self) {
        let idx = self.category as usize;
        SUPPRESS_DEPTHS.with(|depths| {
            let mut d = depths.borrow_mut();
            d[idx] = d[idx].saturating_sub(1);
        });
    }
}

/// Returns `true` if `category` is currently suppressed on the calling thread.
#[inline]
pub fn is_suppressed(category: SuppressCategory) -> bool {
    SUPPRESS_DEPTHS.with(|depths| depths.borrow()[category as usize] > 0)
}

/// Tracks GUIDs intentionally marked for destruction before calling Unity's deferred
/// `Object.Destroy`, so the subsequent `OnDestroy` hook recognizes them as remote/local-planned
/// deletions and does not re-broadcast duplicate destroy events.
#[derive(Debug, Default, Clone)]
pub struct PendingDestroySet {
    guids: HashSet<String>,
}

impl PendingDestroySet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark `guid` prior to invoking `UnityEngine.Object.Destroy`.
    pub fn mark(&mut self, guid: impl Into<String>) -> bool {
        self.guids.insert(guid.into())
    }

    /// Consume `guid` inside an `OnDestroy` callback; returns `true` if it was marked.
    pub fn consume(&mut self, guid: &str) -> bool {
        self.guids.remove(guid)
    }

    /// Query without consuming whether `guid` is currently marked for pending destruction.
    #[inline]
    pub fn contains(&self, guid: &str) -> bool {
        self.guids.contains(guid)
    }

    /// Clear all pending marks (e.g. on scene unload).
    pub fn clear(&mut self) {
        self.guids.clear();
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.guids.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.guids.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppress_guard_is_per_category_and_nestable() {
        assert!(!is_suppressed(SuppressCategory::Doors));
        assert!(!is_suppressed(SuppressCategory::Elevators));

        {
            let _door_outer = SuppressGuard::enter(SuppressCategory::Doors);
            assert!(is_suppressed(SuppressCategory::Doors));
            assert!(!is_suppressed(SuppressCategory::Elevators));
            assert!(!is_suppressed(SuppressCategory::Items));

            {
                let _door_inner = SuppressGuard::enter(SuppressCategory::Doors);
                let _elev = SuppressGuard::enter(SuppressCategory::Elevators);
                let _vitals = SuppressGuard::enter(SuppressCategory::Vitals);
                let _speech = SuppressGuard::enter(SuppressCategory::Speech);
                let _anim = SuppressGuard::enter(SuppressCategory::Anim);
                assert!(is_suppressed(SuppressCategory::Doors));
                assert!(is_suppressed(SuppressCategory::Elevators));
                assert!(is_suppressed(SuppressCategory::Vitals));
                assert!(is_suppressed(SuppressCategory::Speech));
                assert!(is_suppressed(SuppressCategory::Anim));
            }

            // Inner guards dropped; outer door guard remains active.
            assert!(is_suppressed(SuppressCategory::Doors));
            assert!(!is_suppressed(SuppressCategory::Elevators));
            assert!(!is_suppressed(SuppressCategory::Vitals));
            assert!(!is_suppressed(SuppressCategory::Speech));
            assert!(!is_suppressed(SuppressCategory::Anim));
        }

        assert!(!is_suppressed(SuppressCategory::Doors));
    }

    #[test]
    fn suppress_guard_restores_on_panic_unwind() {
        let res = std::panic::catch_unwind(|| {
            let _g = SuppressGuard::enter(SuppressCategory::Appearance);
            assert!(is_suppressed(SuppressCategory::Appearance));
            panic!("intentional unwind test");
        });
        assert!(res.is_err());
        assert!(!is_suppressed(SuppressCategory::Appearance));
    }

    #[test]
    fn pending_destroy_set_marks_and_consumes_once() {
        let mut set = PendingDestroySet::new();
        assert!(set.is_empty());
        assert!(set.mark("11111111-2222-3333-4444-555555555555"));
        assert!(!set.mark("11111111-2222-3333-4444-555555555555"));
        assert_eq!(set.len(), 1);
        assert!(set.contains("11111111-2222-3333-4444-555555555555"));

        // First OnDestroy consumes the mark; duplicate call returns false.
        assert!(set.consume("11111111-2222-3333-4444-555555555555"));
        assert!(!set.consume("11111111-2222-3333-4444-555555555555"));
        assert!(set.is_empty());
    }
}
