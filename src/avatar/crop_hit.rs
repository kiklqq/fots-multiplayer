//! 1-Click Riding Crop (`Proto.ItemMeleeWeapon`) ActionWheel strike & target-side hit reaction
//! (`#428` §3a / `#430`).
//!
//! Safety invariants:
//! - Plays `Repository.spankSound (+0x240)` directly on `local_char.audioSourceBody (+0x930)`
//!   (bypassing `DetectableSoundTemplate::Play` so no guard noise alerts fire, and unaffected by
//!   `MP_MUTE_CHARACTER_VOICES` which only mutes conversation/breathing `AudioSource`s).
//! - Nudges `local_char.model.comfort (+0x70)` gently (clamped `>= 0.15`) without risking knockout
//!   or death.

use crate::avatar::clone_traits::{OFFSET_TRAIT_PREVIOUS_VALUE, OFFSET_TRAIT_VALUE};
use crate::avatar::reactions::{
    OFFSET_CHARACTER_AUDIO_SOURCE_BODY, OFFSET_SOUND_TEMPLATE_CLIPS,
    OFFSET_SOUND_TEMPLATE_PITCH_RANGE, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE,
    play_clip_on_audio_source,
};
use crate::avatar::vitals::OFFSET_CHARACTER_MODEL_COMFORT;
use crate::game_sync::hooks_anim::{
    OFFSET_CHARACTER_OP_LEFT_HAND, OFFSET_CHARACTER_OP_RIGHT_HAND,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
};
use crate::plugin::log_info_host;
use core::ffi::c_void;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{
    CachedRvaMethod, Il2CppList, Il2CppString, read_field, write_value_field,
};
use fots_modloader_sdk::unity::{Component, GameObject, is_unity_object_alive, read_repository};

/// Lowercase ActionWheel command identifier for 1-click Riding Crop strike (`#430`).
pub const MP_CMD_STRIKE_CROP: &str = "mp_strike_crop";
pub const LABEL_MP_STRIKE_CROP: &str = "Strike";
/// Priority: `Put on (20) > Strike (18) > Put Down (15) > Help Up (10) > Open (5) > Carry (4/3) > Push (-10)`.
pub const PRIORITY_MP_STRIKE_CROP: i32 = 18;

/// Verified `Proto.ItemMeleeWeapon` metadata (`dump.cs` TypeDefIndex 2276).
pub const TYPE_ITEM_MELEE_WEAPON: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "ItemMeleeWeapon",
    typedef_index: 2276,
};

/// Verified `Proto.Repository.spankSound` (`DetectableSoundTemplate`) offset (`dump.cs`).
pub const OFFSET_REPOSITORY_SPANK_SOUND: usize = 0x240;

/// Verified non-ICF (`count=1`) RVA for `Proto.ItemMeleeWeapon::Animate(string)` (`dump.cs`).
pub const RVA_ITEM_MELEE_WEAPON_ANIMATE: usize = 0x817790;

static METHOD_CHAR_GET_ITEMS_ON_OPERATOR_CROP: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"GetItemsOnOperator\0",
    1,
    RVA_CHARACTER_GET_ITEMS_ON_OPERATOR,
    "Proto.Character::GetItemsOnOperator(Operator)",
);
static METHOD_MELEE_WEAPON_ANIMATE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_ITEM_MELEE_WEAPON,
    b"Animate\0",
    1,
    RVA_ITEM_MELEE_WEAPON_ANIMATE,
    "Proto.ItemMeleeWeapon::Animate",
);

/// Find a held melee weapon (`Proto.Item` carrying a live `Proto.ItemMeleeWeapon` component,
/// e.g. `crop_natalie` / `crop_virginia`) in `local_char`'s right or left hand (`#430`).
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub unsafe fn find_held_melee_weapon(local_char: *mut Il2CppObject) -> Option<*mut Il2CppObject> {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return None;
        }
        for op_offset in [
            OFFSET_CHARACTER_OP_RIGHT_HAND,
            OFFSET_CHARACTER_OP_LEFT_HAND,
        ] {
            let op_ptr: *mut Il2CppObject = read_field(local_char, op_offset);
            if !is_unity_object_alive(op_ptr) {
                continue;
            }
            let mut params: [*mut c_void; 1] = [op_ptr as *mut c_void];
            let Ok(list_ptr) =
                METHOD_CHAR_GET_ITEMS_ON_OPERATOR_CROP.invoke_instance(local_char, &mut params)
            else {
                continue;
            };
            if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
                for &item in list.as_slice() {
                    if !is_unity_object_alive(item)
                        || read_field::<u8>(
                            item,
                            offsets::proto::actor::instance::MARKED_FOR_DESTROY,
                        ) != 0
                    {
                        continue;
                    }
                    if let Some(item_go) = Component::game_object(item)
                        && !GameObject::get_components_in_children(
                            item_go,
                            TYPE_ITEM_MELEE_WEAPON,
                            true,
                        )
                        .is_empty()
                    {
                        return Some(item);
                    }
                }
            }
        }
        None
    }
}

/// Trigger `Proto.ItemMeleeWeapon::Animate(expression_name)` (`0x817790`) on the `ItemMeleeWeapon`
/// component attached to `item` (e.g. `"spank"` or `"hit"`), returning `true` if invoked cleanly.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Item`.
pub unsafe fn trigger_local_melee_weapon_animate(
    item: *mut Il2CppObject,
    expression_name: &str,
) -> bool {
    unsafe {
        if !is_unity_object_alive(item) {
            return false;
        }
        let Some(item_go) = Component::game_object(item) else {
            return false;
        };
        let comps = GameObject::get_components_in_children(item_go, TYPE_ITEM_MELEE_WEAPON, true);
        let Some(&weapon) = comps.iter().find(|&&c| is_unity_object_alive(c)) else {
            return false;
        };
        let Ok(expr_str) = Il2CppString::new(expression_name) else {
            return false;
        };
        METHOD_MELEE_WEAPON_ANIMATE
            .call1_unbox::<u8, _>(weapon, expr_str)
            .is_ok_and(|v| v != 0)
    }
}

/// Pure helper computing clamped post-hit `comfort` value (gently dips comfort by `0.08` without
/// ever dropping below `0.15` so a crop strike stings/flinches without knocking out).
#[inline]
pub fn compute_post_melee_hit_comfort(current: f32) -> f32 {
    if !current.is_finite() {
        return 0.5;
    }
    (current - 0.08).clamp(0.15, 1.0)
}

/// Apply an incoming remote riding-crop / melee strike reaction onto the victim's real
/// `local_char`: plays `Repository.spankSound (+0x240)` on `local_char.audioSourceBody (+0x930)`
/// and applies a brief comfort/pain sting (`#428` §3a / `#430`).
///
/// # Safety
/// Must be called on the Unity main thread with a live local `Proto.Character`.
pub unsafe fn apply_local_melee_hit_reaction(local_char: *mut Il2CppObject) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return false;
        }

        let mut played_sfx = false;
        if let Some(repo) = read_repository() {
            let spank_tmpl: *mut Il2CppObject = read_field(repo, OFFSET_REPOSITORY_SPANK_SOUND);
            if is_unity_object_alive(spank_tmpl) {
                let clips_ptr: *mut Il2CppObject =
                    read_field(spank_tmpl, OFFSET_SOUND_TEMPLATE_CLIPS);
                if let Some(clips) = Il2CppList::<*mut Il2CppObject>::from_raw(clips_ptr)
                    && let Some(&clip) =
                        clips.as_slice().iter().find(|&&c| is_unity_object_alive(c))
                {
                    let p_min: f32 = read_field(spank_tmpl, OFFSET_SOUND_TEMPLATE_PITCH_RANGE);
                    let p_max: f32 = read_field(spank_tmpl, OFFSET_SOUND_TEMPLATE_PITCH_RANGE + 4);
                    let v_min: f32 = read_field(spank_tmpl, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE);
                    let v_max: f32 = read_field(spank_tmpl, OFFSET_SOUND_TEMPLATE_VOLUME_RANGE + 4);
                    let pitch = if p_min.is_finite() && p_max.is_finite() && p_max > 0.0 {
                        (p_min + p_max) * 0.5
                    } else {
                        1.0
                    };
                    let vol = if v_min.is_finite() && v_max.is_finite() && v_max > 0.0 {
                        (v_min + v_max) * 0.5
                    } else {
                        0.85
                    };
                    let body_src: *mut Il2CppObject =
                        read_field(local_char, OFFSET_CHARACTER_AUDIO_SOURCE_BODY);
                    played_sfx = play_clip_on_audio_source(
                        body_src,
                        core::ptr::null_mut(),
                        clip,
                        vol,
                        pitch,
                    );
                }
            }
        }

        // Gentle comfort sting on local_char's CharacterModel (clamped >= 0.15).
        let model: *mut Il2CppObject =
            read_field(local_char, offsets::proto::character::instance::MODEL);
        let mut nudged_comfort = false;
        if is_unity_object_alive(model) {
            let comfort_trait: *mut Il2CppObject =
                read_field(model, OFFSET_CHARACTER_MODEL_COMFORT);
            if !comfort_trait.is_null() {
                let cur: f32 = read_field(comfort_trait, OFFSET_TRAIT_VALUE);
                let next = compute_post_melee_hit_comfort(cur);
                write_value_field::<f32>(comfort_trait, OFFSET_TRAIT_PREVIOUS_VALUE, cur);
                write_value_field::<f32>(comfort_trait, OFFSET_TRAIT_VALUE, next);
                nudged_comfort = true;
            }
        }

        log_info_host(
            "mp-avatar",
            format!(
                "applied incoming MeleeHit reaction on localChar=0x{:X} (spank_sfx={played_sfx}, comfort_sting={nudged_comfort})",
                local_char as usize
            ),
        );
        played_sfx || nudged_comfort
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatar::peer_actions::{PRIORITY_MP_CARRY_PUTDOWN, PRIORITY_MP_EQUIP_HELD};

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn crop_hit_constants_priority_and_comfort_clamp() {
        assert_eq!(MP_CMD_STRIKE_CROP, "mp_strike_crop");
        assert_eq!(LABEL_MP_STRIKE_CROP, "Strike");
        assert!(PRIORITY_MP_STRIKE_CROP < PRIORITY_MP_EQUIP_HELD);
        assert!(PRIORITY_MP_STRIKE_CROP > PRIORITY_MP_CARRY_PUTDOWN);
        assert_eq!(TYPE_ITEM_MELEE_WEAPON.typedef_index, 2276);
        assert_eq!(OFFSET_REPOSITORY_SPANK_SOUND, 0x240);
        assert_eq!(RVA_ITEM_MELEE_WEAPON_ANIMATE, 0x817790);

        assert!((compute_post_melee_hit_comfort(1.0) - 0.92).abs() < 1e-5);
        assert!((compute_post_melee_hit_comfort(0.18) - 0.15).abs() < 1e-5);
        assert!((compute_post_melee_hit_comfort(0.05) - 0.15).abs() < 1e-5);
        assert!((compute_post_melee_hit_comfort(f32::NAN) - 0.5).abs() < 1e-5);
    }
}
