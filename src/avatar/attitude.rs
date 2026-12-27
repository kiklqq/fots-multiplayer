//! Verified `Proto.Attachment` liveness checks and `Proto.Character` Attitude/Submissive posture
//! synchronization helpers (`#591`/`#592`).
//!
//! Key binary invariant (`dump.cs` TypeDefIndex 1747):
//! `Proto.Attachment` is a `[Serializable]` managed class, so Unity initializes serialized
//! `Character.currentSubAttachment (+0xBF8)` / `currentAttitudeAttachment (+0xC00)` fields to a
//! **non-null empty `Attachment`** with `active (+0x10) == 0` and `template (+0x28) == null`.
//! Always check [`is_attachment_live`] rather than raw `!ptr.is_null()`.

use crate::avatar::carry::has_active_carrier_attachment;
use crate::avatar::clone_guards::write_ref_or_raw;
use crate::avatar::pose::{BODY_OVERRIDE_ZONE_ARMS, assert_clone_animated_base_layers};
use crate::avatar::vitals::{
    OFFSET_CHARACTER_ATTITUDE, OFFSET_CHARACTER_BODY_OVERRIDE_ATTACHMENTS,
    OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT, OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
    OFFSET_ITEM_CONTAINED_ATTACHMENTS, RVA_CHARACTER_SET_ATTITUDE, RVA_CHARACTER_SET_SUB,
    RemoteVitalsState, normalize_character_attitude, refresh_character_body_overrides,
};
use crate::plugin::log_warn_host;
use crate::protocol::character_attitude;
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppArray, Il2CppList, read_field, write_value_field,
};
use fots_modloader_sdk::unity::is_unity_object_alive;
use std::collections::HashSet;

/// Verified `Proto.Attachment` instance field offsets (`dump.cs` TypeDefIndex 1747).
pub const OFFSET_ATTACHMENT_ACTIVE: usize = 0x10;
pub const OFFSET_ATTACHMENT_ITEM: usize = 0x18;
pub const OFFSET_ATTACHMENT_TEMPLATE: usize = 0x28;

/// Verified non-ICF (`count=1`) RVAs for attitude attachment cleanup & posture recalculation (`#591`).
pub const RVA_ITEM_REMOVE_SINGLE_ATTACHMENT: usize = 0x7EFFC0;
pub const RVA_CHARACTER_GET_ATTITUDE_ATTACHMENT_TEMPLATE: usize = 0x72E5A0;
pub const RVA_CHARACTER_RESET_POSTURES: usize = 0x755190;
pub const RVA_ITEM_RECALCULATE_POSTURES: usize = 0x7EC640;

static METHOD_SET_SUB_ATT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetSub\0",
    1,
    RVA_CHARACTER_SET_SUB,
    "Proto.Character::SetSub",
);
static METHOD_SET_ATTITUDE_ATT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"SetAttitude\0",
    1,
    RVA_CHARACTER_SET_ATTITUDE,
    "Proto.Character::SetAttitude",
);
static METHOD_GET_ATTITUDE_TMPL: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetAttitudeAttachmentTemplate\0",
    1,
    RVA_CHARACTER_GET_ATTITUDE_ATTACHMENT_TEMPLATE,
    "Proto.Character::GetAttitudeAttachmentTemplate",
);
static METHOD_REMOVE_SINGLE_ATTACHMENT: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"RemoveSingleAttachment\0",
    2,
    RVA_ITEM_REMOVE_SINGLE_ATTACHMENT,
    "Proto.Item::RemoveSingleAttachment",
);
static METHOD_RESET_POSTURES: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"ResetPostures\0",
    0,
    RVA_CHARACTER_RESET_POSTURES,
    "Proto.Character::ResetPostures",
);
static METHOD_RECALCULATE_POSTURES: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::ITEM,
    b"RecalculatePostures\0",
    0,
    RVA_ITEM_RECALCULATE_POSTURES,
    "Proto.Item::RecalculatePostures",
);

/// Pure predicate matching [`is_attachment_live`] for unit tests (`#591`/`#592`).
#[inline]
pub const fn eval_attachment_live(
    ptr_non_null: bool,
    active_flag: u8,
    template_alive: bool,
) -> bool {
    ptr_non_null && active_flag != 0 && template_alive
}

/// Returns `true` iff `att` is a live `Proto.Attachment` (`!null`, `active (+0x10) != 0`, and
/// `template (+0x28)` is a live `UnityEngine.Object`), rejecting Unity's default empty
/// `[Serializable]` `Attachment` placeholder (`#591`/`#592`).
///
/// # Safety
/// Must be called on the Unity main thread with null or a valid `Proto.Attachment` pointer.
pub(crate) unsafe fn is_attachment_live(att: *mut Il2CppObject) -> bool {
    unsafe {
        if att.is_null() {
            return false;
        }
        let active: u8 = read_field(att, OFFSET_ATTACHMENT_ACTIVE);
        if active == 0 {
            return false;
        }
        let tmpl: *mut Il2CppObject = read_field(att, OFFSET_ATTACHMENT_TEMPLATE);
        eval_attachment_live(true, active, is_unity_object_alive(tmpl))
    }
}

unsafe fn remove_single_attachment(
    character: *mut Il2CppObject,
    att: *mut Il2CppObject,
    mut recalc: u8,
) -> bool {
    unsafe {
        if !is_unity_object_alive(character) || att.is_null() {
            return false;
        }
        let mut args: [*mut c_void; 2] = [
            att as *mut c_void,
            (&mut recalc as *mut u8).cast::<c_void>(),
        ];
        METHOD_REMOVE_SINGLE_ATTACHMENT
            .invoke_instance(character, &mut args)
            .is_ok()
    }
}

/// Strip cloned `item == null` virtual attitude/sub `Attachment`s from `clone_char`'s
/// `containedAttachments (+0x448)` BEFORE zeroing `currentSubAttachment (+0xBF8)` and
/// `currentAttitudeAttachment (+0xC00)` so a newly cloned avatar never permanently inherits the
/// viewer's Submissive/Dominant/kneeling posture (`#591`/`#592`).
///
/// Strictly guards against aliasing any `Attachment` belonging to `local_char`.
///
/// # Safety
/// Must be called on the Unity main thread during `configure_cloned_dummy`.
pub(crate) unsafe fn strip_cloned_virtual_attitude_attachments(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
) -> usize {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return 0;
        }
        let mut local_atts: HashSet<usize> = HashSet::new();
        if is_unity_object_alive(local_char) {
            for off in [
                OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
                OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT,
            ] {
                let p: *mut Il2CppObject = read_field(local_char, off);
                if !p.is_null() {
                    local_atts.insert(p as usize);
                }
            }
            let local_list: *mut Il2CppObject =
                read_field(local_char, OFFSET_ITEM_CONTAINED_ATTACHMENTS);
            if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(local_list) {
                for &a in list.as_slice() {
                    if !a.is_null() {
                        local_atts.insert(a as usize);
                    }
                }
            }
        }

        let mut to_remove: Vec<*mut Il2CppObject> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();
        for off in [
            OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
            OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT,
        ] {
            let p: *mut Il2CppObject = read_field(clone_char, off);
            if is_attachment_live(p)
                && !local_atts.contains(&(p as usize))
                && seen.insert(p as usize)
            {
                to_remove.push(p);
            }
        }

        let clone_list_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_ITEM_CONTAINED_ATTACHMENTS);
        let local_list_ptr: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, OFFSET_ITEM_CONTAINED_ATTACHMENTS)
        } else {
            core::ptr::null_mut()
        };
        if !clone_list_ptr.is_null()
            && clone_list_ptr != local_list_ptr
            && let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(clone_list_ptr)
        {
            for &att in list.as_slice() {
                if att.is_null()
                    || local_atts.contains(&(att as usize))
                    || !seen.insert(att as usize)
                {
                    continue;
                }
                let item_ptr: *mut Il2CppObject = read_field(att, OFFSET_ATTACHMENT_ITEM);
                if item_ptr.is_null() {
                    to_remove.push(att);
                }
            }
        }

        let mut removed = 0usize;
        for att in to_remove {
            if remove_single_attachment(clone_char, att, 0) {
                removed += 1;
            }
        }
        removed
    }
}

/// Returns `true` if `clone_char`'s live `attitude (+0x668)` matches `expected_att`, its
/// `currentAttitudeAttachment (+0xC00)` is live with the matching template in
/// `containedAttachments (+0x448)` (when expected_att has a template), and no stale
/// `currentSubAttachment (+0xBF8)` remains active when `expected_att != SUBMISSIVE` (`#591`/`#592`).
pub(crate) unsafe fn is_clone_attitude_attachment_healthy(
    clone_char: *mut Il2CppObject,
    expected_att: i16,
) -> bool {
    unsafe {
        let live_att =
            normalize_character_attitude(read_field::<i32>(clone_char, OFFSET_CHARACTER_ATTITUDE));
        if live_att != expected_att {
            return false;
        }
        if expected_att != character_attitude::SUBMISSIVE
            && is_attachment_live(read_field(
                clone_char,
                OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
            ))
        {
            return false;
        }

        let mut att_i32 = i32::from(expected_att);
        let expected_tmpl = METHOD_GET_ATTITUDE_TMPL
            .call1(clone_char, &mut att_i32)
            .ok()
            .filter(|&p| is_unity_object_alive(p));

        let att_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT);
        let Some(expected_tmpl_ptr) = expected_tmpl else {
            return !is_attachment_live(att_ptr);
        };
        if !is_attachment_live(att_ptr) {
            return false;
        }
        let actual_tmpl: *mut Il2CppObject = read_field(att_ptr, OFFSET_ATTACHMENT_TEMPLATE);
        if actual_tmpl != expected_tmpl_ptr {
            return false;
        }
        let list_ptr: *mut Il2CppObject = read_field(clone_char, OFFSET_ITEM_CONTAINED_ATTACHMENTS);
        Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr)
            .is_some_and(|l| l.as_slice().contains(&att_ptr))
    }
}

/// Apply `target_att` cleanly onto `clone_char`:
/// - Removes any stale live `currentSubAttachment (+0xBF8)` via `RemoveSingleAttachment` when
///   leaving `Submissive`, then resets/recalculates postures.
/// - Skips re-invoking `SetAttitude` when `currentAttitudeAttachment` is already live & healthy
///   for `target_att` so vanilla never leaks duplicate orphaned attitude attachments (`#591`/`#592`).
pub(crate) unsafe fn apply_clone_attitude_core(
    clone_char: *mut Il2CppObject,
    target_att: i16,
) -> bool {
    unsafe {
        if target_att != character_attitude::SUBMISSIVE {
            let sub_att: *mut Il2CppObject =
                read_field(clone_char, OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT);
            if is_attachment_live(sub_att) {
                let _ = remove_single_attachment(clone_char, sub_att, 1);
                write_ref_or_raw(
                    clone_char,
                    OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
                    core::ptr::null_mut(),
                );
                let _ = METHOD_RESET_POSTURES.call0(clone_char);
                let _ = METHOD_RECALCULATE_POSTURES.call0(clone_char);
            }
        }

        if is_clone_attitude_attachment_healthy(clone_char, target_att) {
            return true;
        }

        let mut att_i32 = i32::from(target_att);
        if let Err(err) = METHOD_SET_ATTITUDE_ATT.call1(clone_char, &mut att_i32) {
            log_warn_host(
                "mp-avatar",
                format!(
                    "Character::SetAttitude({att_i32}) failed on clone=0x{:X}: {err}",
                    clone_char as usize
                ),
            );
            // Call `SetSub` BEFORE writing `OFFSET_CHARACTER_ATTITUDE` because `SetSub(true)`
            // early-returns whenever `controlMode == 0 && attitude == 100` (`#530`/`#531`).
            let mut sub_val: u8 = u8::from(target_att == character_attitude::SUBMISSIVE);
            let _ = METHOD_SET_SUB_ATT.call1(clone_char, &mut sub_val);
            write_value_field::<i32>(clone_char, OFFSET_CHARACTER_ATTITUDE, att_i32);
        }
        is_clone_attitude_attachment_healthy(clone_char, target_att)
    }
}

/// Re-apply a peer's active `Attitude` after `apply_dummy_skin_and_appearance` swaps
/// `clone_model.template` so preset swaps never drop Submissive/Casual/Dominant posture (`#531`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `clone_char` distinct from `local_char`.
pub(crate) unsafe fn reapply_clone_attitude_after_appearance(
    clone_char: *mut Il2CppObject,
    local_char: *mut Il2CppObject,
    state: &mut RemoteVitalsState,
) {
    unsafe {
        if !is_unity_object_alive(clone_char) || (!local_char.is_null() && clone_char == local_char)
        {
            return;
        }
        state.attitude_null_after_set = None;
        let target_att = state.latest.map_or(character_attitude::CASUAL, |v| {
            normalize_character_attitude(i32::from(v.attitude))
        });
        let _guard = SuppressGuard::enter(SuppressCategory::Items);
        let has_att = apply_clone_attitude_core(clone_char, target_att);
        state.attitude_null_after_set = (!has_att).then_some(target_att);
        refresh_character_body_overrides(clone_char);
        let local_anim: *mut Il2CppObject = if is_unity_object_alive(local_char) {
            read_field(local_char, offsets::proto::character::instance::ANIMATOR)
        } else {
            core::ptr::null_mut()
        };
        assert_clone_animated_base_layers(clone_char, local_anim);
    }
}

/// Resolve the target `OverrideArms` Animator layer weight: when `has_active_arms_override` is
/// `true` (attitude/carry/restraint), never lower the layer below its current weight during
/// `Shift` release fade-out (`1.0 -> 0.05 -> 0.0`), returning `None` to skip writing (`#530`/`#531`).
pub fn resolve_override_arms_layer_weight(
    requested: f32,
    current_layer_weight: f32,
    has_active_arms_override: bool,
) -> Option<f32> {
    let req = if requested.is_finite() {
        requested.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if !has_active_arms_override {
        return Some(req);
    }
    let cur = if current_layer_weight.is_finite() && current_layer_weight >= 0.0 {
        current_layer_weight.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if req > cur + 1e-3 { Some(req) } else { None }
}

/// Returns `true` when `clone_char` has an active Arms body-override source (carry attachment,
/// live `currentSubAttachment (+0xBF8)`, live non-Casual `currentAttitudeAttachment (+0xC00)`,
/// or any entry in `bodyOverrideAttachments (+0x450)[Arms=3]`) so `drive_dummy_pose` never
/// clobbers `OverrideArms` back to `0.0` (`#464`, `#591`/`#592`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn clone_has_active_arms_override(clone_char: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(clone_char) {
            return false;
        }
        if has_active_carrier_attachment(clone_char) {
            return true;
        }
        if is_attachment_live(read_field(
            clone_char,
            OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT,
        )) {
            return true;
        }
        let att_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT);
        if is_attachment_live(att_ptr) {
            let att_raw: i32 = read_field(clone_char, OFFSET_CHARACTER_ATTITUDE);
            if normalize_character_attitude(att_raw) != character_attitude::CASUAL {
                return true;
            }
        }
        let overrides_ptr: *mut Il2CppObject =
            read_field(clone_char, OFFSET_CHARACTER_BODY_OVERRIDE_ATTACHMENTS);
        if let Some(zones) = Il2CppArray::<*mut Il2CppObject>::from_raw(overrides_ptr)
            && let Some(&arms_list) = zones.as_slice().get(BODY_OVERRIDE_ZONE_ARMS)
            && Il2CppList::<*mut Il2CppObject>::from_raw(arms_list)
                .is_some_and(|l| !l.as_slice().is_empty())
        {
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatar::vitals::resolve_effective_character_attitude;

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn attachment_liveness_rejects_empty_serializable_placeholder_and_verifies_constants() {
        assert_eq!(OFFSET_ATTACHMENT_ACTIVE, 0x10);
        assert_eq!(OFFSET_ATTACHMENT_ITEM, 0x18);
        assert_eq!(OFFSET_ATTACHMENT_TEMPLATE, 0x28);
        assert_eq!(OFFSET_CHARACTER_CURRENT_SUB_ATTACHMENT, 0xBF8);
        assert_eq!(OFFSET_CHARACTER_CURRENT_ATTITUDE_ATTACHMENT, 0xC00);
        assert_eq!(OFFSET_ITEM_CONTAINED_ATTACHMENTS, 0x448);
        assert_eq!(RVA_ITEM_REMOVE_SINGLE_ATTACHMENT, 0x7EFFC0);
        assert_eq!(RVA_CHARACTER_GET_ATTITUDE_ATTACHMENT_TEMPLATE, 0x72E5A0);
        assert_eq!(RVA_CHARACTER_RESET_POSTURES, 0x755190);
        assert_eq!(RVA_ITEM_RECALCULATE_POSTURES, 0x7EC640);

        // Unity `[Serializable]` placeholder: non-null, active=0, template=null -> NOT live!
        assert!(!eval_attachment_live(false, 1, true));
        assert!(!eval_attachment_live(true, 0, false));
        assert!(!eval_attachment_live(true, 0, true));
        assert!(!eval_attachment_live(true, 1, false));
        assert!(eval_attachment_live(true, 1, true));

        // Raw buffer check: non-null empty Attachment (active=0, template=null) returns false
        // so a standing Casual (200) player broadcasts Casual (200), never Submissive (100)!
        let mut empty_att_buf = [0usize; 8];
        let empty_att_ptr = empty_att_buf.as_mut_ptr() as *mut Il2CppObject;
        let has_sub = unsafe { is_attachment_live(empty_att_ptr) };
        assert!(!has_sub);
        assert_eq!(
            resolve_effective_character_attitude(200, has_sub),
            character_attitude::CASUAL
        );
        assert!(!unsafe { is_attachment_live(core::ptr::null_mut()) });
    }
}
