//! Clean starter-outfit selection and equipping for joining Clients so Clients never spawn naked
//! and never inherit Host's worn restraints, locks, or held inventory.

use crate::avatar::is_unity_object_alive;
use crate::game_sync::il2cpp_ops::{
    get_component_transform, get_transform_position, get_transform_rotation,
};
use crate::game_sync::items::instantiate_item_by_prefab;
use crate::game_sync::methods_items::{
    METHOD_ITEM_SET_OWNER, build_managed_string_array, generate_runtime_guid, stamp_canonical_guid,
};
use crate::plugin::{log_info_host, log_warn_host};
use crate::protocol::{ItemOwnerSyncData, NetQuat, NetVec3, SpawnEntityData, TargetRef};
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppObject};
use fots_modloader_sdk::generated::offsets;
use fots_modloader_sdk::il2cpp::{Il2CppList, read_field};

/// Default clean starter outfit (Sandy's standard outfit present in `"Actors"` in every save).
pub const DEFAULT_STARTER_OUTFIT: &[(&str, &[&str])] = &[
    ("bra_sandy", &["body"]),
    ("panties_sandy", &["body"]),
    ("workshirt", &["body"]),
    ("workpants", &["body"]),
    ("sneakers", &["body"]),
];

/// Ultimate Repository fallback starter outfit (`camisole` is always in `Repository.prefabs`).
pub const FALLBACK_REPO_STARTER_OUTFIT: &[(&str, &[&str])] = &[("camisole", &["body"])];

const OUTFIT_VIRGINIA: &[(&str, &[&str])] = &[
    ("sweet_bra", &["body"]),
    ("sweet_panties", &["body"]),
    ("businesswoman_jacket_beige", &["body"]),
    ("businesswoman_skirt_beige", &["body"]),
    ("businesswoman_pumps_beige", &["body"]),
];

const OUTFIT_ISABELLE: &[(&str, &[&str])] = &[
    ("sweet_bra", &["body"]),
    ("sweet_panties", &["body"]),
    ("businesswoman_jacket_isabelle", &["body"]),
    ("businesswoman_skirt_isabelle", &["body"]),
    ("businesswoman_pumps_isabelle", &["body"]),
];

const OUTFIT_LAURA: &[(&str, &[&str])] = &[
    ("bra_sandy", &["body"]),
    ("panties_sandy", &["body"]),
    ("maid_dress", &["body"]),
    ("maid_stockings", &["body"]),
    ("maid_shoes", &["body"]),
    ("maid_apron", &["body"]),
    ("maid_headband", &["body"]),
];

const OUTFIT_MINA: &[(&str, &[&str])] = &[
    ("bra_sandy", &["body"]),
    ("nurse_panties", &["body"]),
    ("nurse_dress", &["body"]),
    ("nurse_shoes", &["body"]),
    ("nurse_cap", &["body"]),
];

const OUTFIT_GAIL: &[(&str, &[&str])] = &[
    ("breakaway_body_gail", &["body"]),
    ("breakaway_boots_gail", &["body"]),
];

const OUTFIT_JENNY: &[(&str, &[&str])] = &[
    ("diosuit_jacket_jenny", &["body"]),
    ("diosuit_pants_jenny", &["body"]),
    ("diosuit_booties_jenny", &["body"]),
];

const OUTFIT_KATE: &[(&str, &[&str])] = &[
    ("diosuit_jacket_kate", &["body"]),
    ("diosuit_pants_kate", &["body"]),
    ("diosuit_booties_kate", &["body"]),
];

const OUTFIT_MONICA: &[(&str, &[&str])] = &[
    ("breakaway_body_monica", &["body"]),
    ("breakaway_jacket_monica", &["body"]),
    ("breakaway_gloves_monica", &["body"]),
    ("breakaway_boots_monica", &["body"]),
];

const OUTFIT_NATALIE: &[(&str, &[&str])] = &[
    ("latex_suit_natalie", &["body"]),
    ("urbanedge_jacket_natalie", &["body"]),
    ("thigh_high_boots_natalie", &["body"]),
];

/// Return the clean clothing-only starter outfit prefabs (never restraints or held items) for a
/// player character preset, defaulting to Sandy's standard outfit (`DEFAULT_STARTER_OUTFIT`).
pub fn starter_outfit_for_preset(
    preset: &str,
) -> &'static [(&'static str, &'static [&'static str])] {
    match preset.trim().to_ascii_lowercase().as_str() {
        "virginia" => OUTFIT_VIRGINIA,
        "isabelle" => OUTFIT_ISABELLE,
        "laura" => OUTFIT_LAURA,
        "mina" => OUTFIT_MINA,
        "gail" => OUTFIT_GAIL,
        "jenny" => OUTFIT_JENNY,
        "kate" => OUTFIT_KATE,
        "monica" => OUTFIT_MONICA,
        "natalie" => OUTFIT_NATALIE,
        _ => DEFAULT_STARTER_OUTFIT,
    }
}

/// Count visible (`displayedOnScreen != 0`) worn/held items currently in `character.contents`.
///
/// # Safety
/// Must be called on the Unity main thread with a valid `Proto.Character` pointer.
pub unsafe fn count_visible_worn_items(character: *mut Il2CppObject) -> usize {
    unsafe {
        if !is_unity_object_alive(character) {
            return 0;
        }
        let contents_ptr: *mut Il2CppObject =
            read_field(character, offsets::proto::item::instance::CONTENTS);
        let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(contents_ptr) else {
            return 0;
        };
        list.as_slice()
            .iter()
            .filter(|&&item| {
                is_unity_object_alive(item)
                    && read_field::<u8>(item, offsets::proto::item::instance::DISPLAYED_ON_SCREEN)
                        != 0
            })
            .count()
    }
}

unsafe fn equip_outfit_list(
    local_char: *mut Il2CppObject,
    outfit: &[(&str, &[&str])],
    local_peer_id: u32,
    spawn_pos: NetVec3,
    spawn_rot: NetQuat,
) -> Vec<(SpawnEntityData, ItemOwnerSyncData)> {
    unsafe {
        let mut equipped = Vec::with_capacity(outfit.len());
        for &(prefab, params_slice) in outfit {
            let Some(item) = instantiate_item_by_prefab(prefab) else {
                continue;
            };
            let guid = generate_runtime_guid();
            if let Err(err) = stamp_canonical_guid(item, guid) {
                log_warn_host(
                    "mp-items",
                    format!("starter outfit '{prefab}': stamp_canonical_guid failed: {err}"),
                );
                continue;
            }
            let params_vec: Vec<String> = params_slice.iter().map(|s| (*s).to_string()).collect();
            let str_arr = build_managed_string_array(&params_vec).unwrap_or(core::ptr::null_mut());
            let mut level: i32 = 0;
            let mut sort_type: i32 = 0;
            let mut invoke_params: [*mut c_void; 4] = [
                local_char as *mut c_void,
                str_arr as *mut c_void,
                (&mut level as *mut i32).cast::<c_void>(),
                (&mut sort_type as *mut i32).cast::<c_void>(),
            ];
            match METHOD_ITEM_SET_OWNER.invoke_instance(item, &mut invoke_params) {
                Ok(returned) if is_unity_object_alive(returned) => {
                    let spawn_data = SpawnEntityData {
                        guid,
                        prefab: prefab.to_string(),
                        is_item: true,
                        pos: spawn_pos,
                        rot: spawn_rot,
                        quantity: Some(1),
                        spawner_peer_id: local_peer_id,
                    };
                    let owner_data = ItemOwnerSyncData {
                        item_guid: guid,
                        target: TargetRef::PeerBody(local_peer_id),
                        params: params_vec,
                        level: 0,
                        sort_type: 0,
                        drop_pos: None,
                        drop_rot: None,
                        replaced_by_guid: None,
                        replaced_prefab: None,
                        initiator_peer_id: local_peer_id,
                    };
                    equipped.push((spawn_data, owner_data));
                }
                Ok(_) => {
                    log_warn_host(
                        "mp-items",
                        format!("starter outfit '{prefab}': SetOwner returned null/dead item"),
                    );
                }
                Err(err) => {
                    log_warn_host(
                        "mp-items",
                        format!("starter outfit '{prefab}': SetOwner failed: {err}"),
                    );
                }
            }
        }
        equipped
    }
}

/// Equip clean starter clothes onto the joining Client's `local_char` (when currently naked)
/// with fresh canonical GUIDs and return the `(SpawnEntityData, ItemOwnerSyncData)` pairs to
/// broadcast to Host & other peers via `TargetRef::PeerBody(local_peer_id)`.
///
/// Never steals Host's clothing GUIDs and never equips restraints.
///
/// # Safety
/// Must be called on the Unity main thread after `il2cpp_init` and world load completion.
pub unsafe fn equip_local_starter_clothes(
    local_char: *mut Il2CppObject,
    preset: &str,
    local_peer_id: u32,
) -> Vec<(SpawnEntityData, ItemOwnerSyncData)> {
    unsafe {
        if Il2CppApi::get().is_none() || !is_unity_object_alive(local_char) {
            return Vec::new();
        }
        let already_worn = count_visible_worn_items(local_char);
        if already_worn > 0 {
            log_info_host(
                "mp-items",
                format!(
                    "skipping starter outfit: localChar already wears {already_worn} visible item(s)"
                ),
            );
            return Vec::new();
        }

        let (spawn_pos, spawn_rot) = if let Some(tf) = get_component_transform(local_char) {
            let p = get_transform_position(tf)
                .map(NetVec3::from)
                .unwrap_or(NetVec3::ZERO);
            let r = get_transform_rotation(tf)
                .map(|q| NetQuat::from(q).normalized())
                .unwrap_or(NetQuat::IDENTITY);
            (p, r)
        } else {
            (NetVec3::ZERO, NetQuat::IDENTITY)
        };

        let _i_guard = SuppressGuard::enter(SuppressCategory::Items);
        let _t_guard = SuppressGuard::enter(SuppressCategory::Transforms);

        let primary = starter_outfit_for_preset(preset);
        let mut equipped =
            equip_outfit_list(local_char, primary, local_peer_id, spawn_pos, spawn_rot);
        if equipped.is_empty() && !core::ptr::eq(primary.as_ptr(), DEFAULT_STARTER_OUTFIT.as_ptr())
        {
            equipped = equip_outfit_list(
                local_char,
                DEFAULT_STARTER_OUTFIT,
                local_peer_id,
                spawn_pos,
                spawn_rot,
            );
        }
        if equipped.is_empty() {
            equipped = equip_outfit_list(
                local_char,
                FALLBACK_REPO_STARTER_OUTFIT,
                local_peer_id,
                spawn_pos,
                spawn_rot,
            );
        }

        log_info_host(
            "mp-items",
            format!(
                "equipped {} clean starter clothing item(s) for preset '{}' (peer #{local_peer_id})",
                equipped.len(),
                preset.trim()
            ),
        );
        equipped
    }
}
