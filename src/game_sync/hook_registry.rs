//! Installation, toggle, and teardown lifecycle for [`GameplayHooks`] backed by
//! [`fots_modloader_sdk::hooks::HookManager`] and [`fots_modloader_sdk::hooks::HookGroup`] (supporting both
//! `fots-loader` host `HookApi` and standalone local `MinHook` modes).

use crate::game_sync::hooks::{
    GameplayHookTarget, gameplay_hook_targets, set_mp_time_lock_active, set_outbound_sync_enabled,
};
use crate::game_sync::hooks_anim::action_anim_hook_targets;
use crate::game_sync::hooks_items::phase2_hook_targets;
use crate::game_sync::hooks_reactions::reaction_hook_targets;
use crate::game_sync::sit_melee::world_leash_hook_targets;
use crate::plugin::log_info_host;
use fots_modloader_il2cpp::Il2CppApi;
use fots_modloader_sdk::hooks::{HookGroup, HookManager};
use std::sync::atomic::Ordering;

pub(crate) fn all_gameplay_hook_targets() -> Vec<GameplayHookTarget> {
    let mut all = Vec::with_capacity(54);
    all.extend_from_slice(&gameplay_hook_targets());
    all.extend_from_slice(&phase2_hook_targets());
    all.extend_from_slice(&reaction_hook_targets());
    all.extend_from_slice(&action_anim_hook_targets());
    all.extend_from_slice(&world_leash_hook_targets());
    all
}

/// Toggleable collection of RAII gameplay hook handles for co-op world interaction replication.
pub struct GameplayHooks {
    group: HookGroup,
    enabled: bool,
}

impl GameplayHooks {
    /// Install (and enable) all non-ICF gameplay hooks via local `MinHook` (`rlib` mode).
    ///
    /// # Safety
    /// Must be called after `Il2CppApi::init` has succeeded. Do not call when running as a
    /// `Mods/multiplayer.dll` plugin; use [`Self::install_via_host`] instead.
    pub unsafe fn install() -> Result<Self, String> {
        let api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
        unsafe { Self::install_with_manager(HookManager::local(api.module_base), "local") }
    }

    /// Install (and enable) all non-ICF gameplay hooks via `fots-loader`'s central [`HookManager`].
    ///
    /// # Safety
    /// `hooks` must wrap a valid `fots-loader` `HookApi` table and `GameAssembly.dll` must
    /// already be loaded and SHA256-verified.
    pub unsafe fn install_via_host(hooks: HookManager) -> Result<Self, String> {
        unsafe { Self::install_with_manager(hooks, "host") }
    }

    unsafe fn install_with_manager(manager: HookManager, mode_label: &str) -> Result<Self, String> {
        let targets = all_gameplay_hook_targets();
        let mut hooks = Self {
            group: HookGroup::new(),
            enabled: false,
        };
        for (label, rva, detour, slot) in targets {
            let (mut handle, orig) = unsafe { manager.hook_rva(rva, detour) }
                .map_err(|e| format!("failed to create hook {label}: {e}"))?;
            slot.store(orig as usize, Ordering::Release);
            handle
                .enable()
                .map_err(|e| format!("failed to enable hook {label}: {e}"))?;
            hooks.group.push(handle);
        }
        hooks.enabled = true;

        log_info_host(
            "mp-sync",
            format!(
                "installed {} co-op gameplay hooks ({mode_label})",
                hooks.group.len()
            ),
        );
        Ok(hooks)
    }

    /// Number of installed gameplay hooks.
    #[inline]
    pub fn len(&self) -> usize {
        self.group.len()
    }

    /// Returns `true` if no gameplay hooks are installed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.group.is_empty()
    }

    /// Temporarily toggle all installed gameplay hooks on or off without removing them.
    pub fn set_enabled(&mut self, enable: bool) -> Result<(), String> {
        if self.enabled == enable {
            return Ok(());
        }
        if enable {
            self.group.enable_all().map_err(|e| e.to_string())?;
        } else {
            self.group.disable_all().map_err(|e| e.to_string())?;
        }
        self.enabled = enable;
        Ok(())
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

impl Drop for GameplayHooks {
    fn drop(&mut self) {
        set_outbound_sync_enabled(false);
        set_mp_time_lock_active(false);
        self.group.clear();
        for (_, _, _, slot) in all_gameplay_hook_targets() {
            slot.store(0, Ordering::Release);
        }
    }
}
