//! Installation, toggle, and teardown lifecycle for [`GameplayHooks`] (both local `MinHook` and
//! `fots-loader` host [`HookApi`] modes).

use crate::game_sync::hooks::{
    GameplayHookTarget, gameplay_hook_targets, set_mp_time_lock_active, set_outbound_sync_enabled,
};
use crate::game_sync::hooks_anim::action_anim_hook_targets;
use crate::game_sync::hooks_items::phase2_hook_targets;
use crate::game_sync::hooks_reactions::reaction_hook_targets;
use crate::game_sync::sit_melee::world_leash_hook_targets;
use crate::plugin::log_info_host;
use core::ffi::c_void;
use fots_modloader_abi::HookApi;
use fots_modloader_il2cpp::Il2CppApi;
use fots_modloader_sdk::hooks::HookGuard;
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

enum ActiveHook {
    Local(HookGuard),
    Host { api: HookApi, handle: u64 },
}

impl ActiveHook {
    fn enable(&mut self) -> Result<(), String> {
        match self {
            Self::Local(g) => g.enable(),
            Self::Host { api, handle } => {
                if *handle == 0 {
                    return Err("cannot enable removed host hook handle".to_string());
                }
                if unsafe { (api.enable)(*handle) } != 0 {
                    Ok(())
                } else {
                    Err(format!("host HookApi::enable({handle}) failed"))
                }
            }
        }
    }

    fn disable(&mut self) -> Result<(), String> {
        match self {
            Self::Local(g) => g.disable(),
            Self::Host { api, handle } => {
                if *handle == 0 {
                    return Ok(());
                }
                if unsafe { (api.disable)(*handle) } != 0 {
                    Ok(())
                } else {
                    Err(format!("host HookApi::disable({handle}) failed"))
                }
            }
        }
    }
}

impl Drop for ActiveHook {
    fn drop(&mut self) {
        if let Self::Host { api, handle } = self
            && *handle != 0
        {
            let h = *handle;
            *handle = 0;
            unsafe {
                let _ = (api.remove)(h);
            }
        }
    }
}

/// Toggleable collection of gameplay hook guards for co-op world interaction replication.
pub struct GameplayHooks {
    guards: Vec<ActiveHook>,
    enabled: bool,
}

impl GameplayHooks {
    /// Install (and enable) all non-ICF gameplay hooks via local `MinHook` (`rlib` mode).
    ///
    /// # Safety
    /// Must be called after `Il2CppApi::init` has succeeded. Do not call when running as a
    /// `Mods/multiplayer.dll` plugin; use [`Self::install_via_host`] instead.
    pub unsafe fn install() -> Result<Self, String> {
        unsafe {
            let api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
            let targets = all_gameplay_hook_targets();
            let mut hooks = Self {
                guards: Vec::with_capacity(targets.len()),
                enabled: false,
            };
            for (label, rva, detour, slot) in targets {
                let mut guard = HookGuard::create_rva(api, rva, detour)
                    .map_err(|e| format!("failed to create hook {label}: {e}"))?;
                slot.store(guard.original_ptr() as usize, Ordering::Release);
                guard
                    .enable()
                    .map_err(|e| format!("failed to enable hook {label}: {e}"))?;
                hooks.guards.push(ActiveHook::Local(guard));
            }
            hooks.enabled = true;

            log_info_host(
                "mp-sync",
                format!(
                    "installed {} co-op gameplay hooks (local)",
                    hooks.guards.len()
                ),
            );
            Ok(hooks)
        }
    }

    /// Install (and enable) all non-ICF gameplay hooks via `fots-loader`'s central [`HookApi`].
    ///
    /// # Safety
    /// `hook_api` must contain valid `fots-loader` function pointers and `GameAssembly.dll`
    /// must already be loaded and SHA256-verified.
    pub unsafe fn install_via_host(hook_api: HookApi) -> Result<Self, String> {
        unsafe {
            let targets = all_gameplay_hook_targets();
            let mut hooks = Self {
                guards: Vec::with_capacity(targets.len()),
                enabled: false,
            };
            for (label, rva, detour, slot) in targets {
                let mut orig: *mut c_void = core::ptr::null_mut();
                let handle =
                    (hook_api.create_rva)(rva.rva, u8::from(rva.icf_shared), detour, &mut orig);
                if handle == 0 {
                    return Err(format!("host create_rva failed for {label}"));
                }
                slot.store(orig as usize, Ordering::Release);
                hooks.guards.push(ActiveHook::Host {
                    api: hook_api,
                    handle,
                });
                if (hook_api.enable)(handle) == 0 {
                    return Err(format!("host enable failed for {label} (handle={handle})"));
                }
            }
            hooks.enabled = true;

            log_info_host(
                "mp-sync",
                format!(
                    "installed {} co-op gameplay hooks (host)",
                    hooks.guards.len()
                ),
            );
            Ok(hooks)
        }
    }

    /// Number of installed gameplay hooks.
    #[inline]
    pub fn len(&self) -> usize {
        self.guards.len()
    }

    /// Returns `true` if no gameplay hooks are installed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.guards.is_empty()
    }

    /// Temporarily toggle all installed gameplay hooks on or off without removing them.
    pub fn set_enabled(&mut self, enable: bool) -> Result<(), String> {
        if self.enabled == enable {
            return Ok(());
        }
        for g in &mut self.guards {
            if enable {
                g.enable()?;
            } else {
                g.disable()?;
            }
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
        self.guards.clear();
        for (_, _, _, slot) in all_gameplay_hook_targets() {
            slot.store(0, Ordering::Release);
        }
    }
}
