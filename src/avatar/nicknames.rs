//! Thread-safe in-game multiplayer nickname override registry for `Proto.Character` avatars.

use crate::plugin::log_warn_host;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject, Il2CppString as RawIl2CppString};
use fots_modloader_sdk::il2cpp::{GcHandle, Il2CppString};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

struct CachedNickname {
    text: String,
    _gc_handle: Option<GcHandle<Il2CppObject>>,
    raw_str: *mut RawIl2CppString,
}

// SAFETY: `raw_str` is either null (offline / unit tests) or a GC-pinned managed `System.String`
// created via `Il2CppString::new` and rooted by `_gc_handle` on the Unity main thread.
// Detours only copy the pointer under a read lock while `_gc_handle` keeps it alive in Boehm GC.
unsafe impl Send for CachedNickname {}
unsafe impl Sync for CachedNickname {}

/// Thread-safe registry mapping `Proto.Character*` (`usize`) -> GC-rooted managed `Il2CppString*`
/// nickname override, with an atomic count fast-path (`~1ns` overhead when empty/offline).
pub struct NicknameOverrides {
    entries: RwLock<HashMap<usize, CachedNickname>>,
    count: AtomicUsize,
}

static GLOBAL_NICKNAME_OVERRIDES: OnceLock<NicknameOverrides> = OnceLock::new();

impl Default for NicknameOverrides {
    fn default() -> Self {
        Self::new()
    }
}

impl NicknameOverrides {
    /// Create an empty override table (useful for isolated unit tests).
    pub fn new() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            count: AtomicUsize::new(0),
        }
    }

    /// Access the process-wide nickname override table consulted by `Operable::get_ShortName`
    /// and `Actor::get_DisplayName` detours.
    pub fn global() -> &'static Self {
        GLOBAL_NICKNAME_OVERRIDES.get_or_init(Self::new)
    }

    /// Number of active character nickname overrides (atomic fast-path counter).
    #[inline]
    pub fn count(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    /// Returns `true` when no nickname overrides are active.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// Register or refresh the nickname override for `character_ptr`.
    ///
    /// When IL2CPP is active, allocates a managed `Il2CppString` and pins it with `GcHandle::new`
    /// (must be invoked on the Unity main thread). Replacing an existing entry automatically frees
    /// the previous `GcHandle`. Empty/whitespace names remove any existing override.
    pub fn set(&self, character_ptr: usize, nickname: &str) {
        if character_ptr == 0 {
            return;
        }
        let trimmed = nickname.trim();
        if trimmed.is_empty() {
            self.remove(character_ptr);
            return;
        }

        let il2cpp_active = Il2CppApi::get().is_some();

        if self.count.load(Ordering::Acquire) > 0 {
            let map = self.entries.read().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&character_ptr)
                && existing.text == trimmed
                && (!il2cpp_active || !existing.raw_str.is_null())
            {
                return;
            }
        }

        let (gc_handle, raw_str) = if il2cpp_active {
            unsafe {
                match Il2CppString::new(trimmed) {
                    Ok(il_str) => {
                        let raw = il_str.as_ptr();
                        match GcHandle::new(raw as *mut Il2CppObject, true) {
                            Ok(handle) => (Some(handle), raw),
                            Err(err) => {
                                log_warn_host(
                                    "mp-avatar",
                                    format!("nickname GcHandle pin failed for '{trimmed}': {err}"),
                                );
                                (None, core::ptr::null_mut())
                            }
                        }
                    }
                    Err(err) => {
                        log_warn_host(
                            "mp-avatar",
                            format!("Il2CppString::new failed for '{trimmed}': {err}"),
                        );
                        (None, core::ptr::null_mut())
                    }
                }
            }
        } else {
            (None, core::ptr::null_mut())
        };

        let new_entry = CachedNickname {
            text: trimmed.to_string(),
            _gc_handle: gc_handle,
            raw_str,
        };

        let old_entry = {
            let mut map = self.entries.write().unwrap_or_else(|e| e.into_inner());
            let prev = map.insert(character_ptr, new_entry);
            self.count.store(map.len(), Ordering::Release);
            prev
        };
        drop(old_entry);
    }

    /// Remove the nickname override for `character_ptr`, freeing its `GcHandle` automatically.
    pub fn remove(&self, character_ptr: usize) -> bool {
        if character_ptr == 0 || self.count.load(Ordering::Acquire) == 0 {
            return false;
        }
        let removed = {
            let mut map = self.entries.write().unwrap_or_else(|e| e.into_inner());
            let prev = map.remove(&character_ptr);
            self.count.store(map.len(), Ordering::Release);
            prev
        };
        let was_present = removed.is_some();
        drop(removed);
        was_present
    }

    /// Clear all nickname overrides and free every pinned `GcHandle`.
    pub fn clear(&self) {
        if self.count.load(Ordering::Acquire) == 0 {
            return;
        }
        let drained: Vec<CachedNickname> = {
            let mut map = self.entries.write().unwrap_or_else(|e| e.into_inner());
            self.count.store(0, Ordering::Release);
            map.drain().map(|(_, v)| v).collect()
        };
        drop(drained);
    }

    /// Pure-Rust nickname lookup testable without an active IL2CPP runtime.
    pub fn override_text_for(&self, character_ptr: usize) -> Option<String> {
        if character_ptr == 0 || self.count.load(Ordering::Acquire) == 0 {
            return None;
        }
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&character_ptr)
            .map(|entry| entry.text.clone())
    }

    /// Fast lookup of the GC-rooted `*mut RawIl2CppString` for `character_ptr` in this table.
    #[inline]
    pub fn lookup_il2cpp_str(&self, character_ptr: usize) -> Option<*mut RawIl2CppString> {
        if character_ptr == 0 || self.count.load(Ordering::Acquire) == 0 {
            return None;
        }
        let map = self.entries.read().unwrap_or_else(|e| e.into_inner());
        map.get(&character_ptr)
            .and_then(|entry| (!entry.raw_str.is_null()).then_some(entry.raw_str))
    }

    /// Detour hot-path lookup against the process-wide override table.
    ///
    /// Performs a lock-free atomic check first so offline gameplay incurs ~1 ns overhead.
    #[inline]
    pub fn get_il2cpp_str(character_ptr: usize) -> Option<*mut RawIl2CppString> {
        if character_ptr == 0 {
            return None;
        }
        GLOBAL_NICKNAME_OVERRIDES
            .get()?
            .lookup_il2cpp_str(character_ptr)
    }
}
