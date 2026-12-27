//! Read-only `Proto.CharacterTemplate` lookup, safe template cloning, 18-material groin-slot
//! preservation, and live `Proto.CharacterModel` skin/morph + hair/face swap (zero AI pollution).

use crate::avatar::hair::{clone_unity_object, swap_hair_and_face_items};
use crate::avatar::is_protected_avatar_ptr;
use crate::avatar::vitals::OFFSET_CHARACTER_MODEL_TEMPLATE_SET;
use crate::game_sync::{
    METHOD_BLEND_SHAPES_RESET_ALL, METHOD_CHARACTER_MODEL_APPLY_MORPHS,
    METHOD_CHARACTER_MODEL_APPLY_SKIN, METHOD_CHARACTER_TEMPLATE_INIT, METHOD_OBJECT_DESTROY,
    METHOD_RENDERER_GET_SHARED_MATERIALS, METHOD_RENDERER_SET_SHARED_MATERIALS,
    ProtoCharacterTemplate, TYPE_UNITY_MATERIAL, apply_character_appearance,
};
use crate::plugin::{log_info_host, log_warn_host};
use crate::profile::is_compatible_human_preset_name;
use crate::protocol::CharacterAppearance;
use crate::suppress::{SuppressCategory, SuppressGuard};
use core::ffi::c_void;
use core::mem::size_of;
use fots_modloader_il2cpp::{Il2CppApi, Il2CppArrayHeader, Il2CppObject};
use fots_modloader_sdk::generated::offsets;
use fots_modloader_sdk::il2cpp::{
    GcHandle, Il2CppArray, Il2CppClassRef, Il2CppList, read_field, read_string_field,
    resolve_class, write_ref_field, write_value_field,
};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{
    GameManager, Resources, is_unity_object_alive, read_il2cpp_object_class_name,
    read_local_character, read_unity_object_name,
};
use std::sync::Mutex;

struct PristineLocalBase {
    local_char_ptr: usize,
    template_handle: Option<GcHandle>,
    materials_handle: Option<GcHandle>,
}

static PRISTINE_LOCAL_BASE: Mutex<Option<PristineLocalBase>> = Mutex::new(None);

/// Snapshot `localChar`'s original un-mutated base `Sandy` `CharacterTemplate` and 18-slot
/// `body.sharedMaterials` ONCE per `localChar` instance before any preset swap mutates it.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn ensure_pristine_local_base_captured(local_char: *mut Il2CppObject) {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return;
        }
        let char_addr = local_char as usize;
        {
            let guard = PRISTINE_LOCAL_BASE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.as_ref()
                && existing.local_char_ptr == char_addr
            {
                let tmpl_alive = existing
                    .template_handle
                    .as_ref()
                    .map(|h| h.target())
                    .is_some_and(|p| is_unity_object_alive(p));
                let mats_alive = existing
                    .materials_handle
                    .as_ref()
                    .map(|h| h.target())
                    .is_some_and(|p| !p.is_null());
                if tmpl_alive || mats_alive {
                    return;
                }
            }
        }

        let model: *mut Il2CppObject =
            read_field(local_char, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return;
        }

        let base_tmpl: *mut Il2CppObject =
            read_field(model, offsets::proto::character_model::instance::TEMPLATE);
        let template_handle = if is_unity_object_alive(base_tmpl)
            && score_template_match("sandy", base_tmpl).is_some()
        {
            GcHandle::new(base_tmpl, false).ok()
        } else {
            None
        };

        let mut materials_handle = None;
        let body: *mut Il2CppObject =
            read_field(model, offsets::proto::character_model::instance::BODY);
        if is_unity_object_alive(body)
            && template_handle.is_some()
            && let (Ok(mats_ptr), Some(api), Ok(mat_cls)) = (
                METHOD_RENDERER_GET_SHARED_MATERIALS.invoke_instance(body, &mut []),
                Il2CppApi::get(),
                resolve_class(TYPE_UNITY_MATERIAL),
            )
            && let Some(body_mats) = Il2CppArray::<*mut Il2CppObject>::from_raw(mats_ptr)
        {
            let len = body_mats.len();
            if len > 0 {
                let copy_arr = (api.il2cpp_array_new)(mat_cls, len);
                if !copy_arr.is_null() {
                    let data_base = (copy_arr as *mut u8).add(size_of::<Il2CppArrayHeader>())
                        as *mut *mut c_void;
                    for (idx, &mat) in body_mats.as_slice().iter().enumerate() {
                        (api.il2cpp_gc_wbarrier_set_field)(
                            copy_arr,
                            data_base.add(idx),
                            mat as *mut c_void,
                        );
                    }
                    materials_handle = GcHandle::new(copy_arr, false).ok();
                }
            }
        }

        if template_handle.is_some() || materials_handle.is_some() {
            let mut guard = PRISTINE_LOCAL_BASE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = Some(PristineLocalBase {
                local_char_ptr: char_addr,
                template_handle,
                materials_handle,
            });
        }
    }
}

unsafe fn read_pristine_sandy_template() -> Option<*mut Il2CppObject> {
    unsafe {
        let guard = PRISTINE_LOCAL_BASE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ptr = guard.as_ref()?.template_handle.as_ref()?.target();
        is_unity_object_alive(ptr).then_some(ptr)
    }
}

unsafe fn read_pristine_sandy_materials() -> Option<*mut Il2CppObject> {
    unsafe {
        let guard = PRISTINE_LOCAL_BASE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ptr = guard.as_ref()?.materials_handle.as_ref()?.target();
        (!ptr.is_null()).then_some(ptr)
    }
}

struct ResolvedTemplate {
    ptr: *mut Il2CppObject,
    matched_name: String,
    asset_name: String,
}

/// Returns `true` if a Unity object name denotes a runtime `(Clone)` instance rather than an
/// immutable original `ScriptableObject` asset.
#[inline]
pub fn is_cloned_template_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("(clone)")
}

/// Strip a trailing `(Clone)` suffix (case-insensitive) for fallback matching against a template's
/// own asset name.
#[inline]
pub fn strip_clone_suffix(name: &str) -> &str {
    let trimmed = name.trim();
    if trimmed.len() >= 7 && trimmed[trimmed.len() - 7..].eq_ignore_ascii_case("(clone)") {
        trimmed[..trimmed.len() - 7].trim()
    } else {
        trimmed
    }
}

/// Compute safe `skinMaterials` length so `body.sharedMaterials` NEVER shrinks below its submesh
/// count (e.g., Sandy's 18-submesh G8F body including slot `[17]: Genitalia` vs 17-material presets).
#[inline]
pub const fn pad_skin_materials_len(tmpl_len: usize, body_len: usize) -> usize {
    if tmpl_len >= body_len {
        tmpl_len
    } else {
        body_len
    }
}

/// Returns `true` if `template_sex` is compatible with `expected_sex` (`-1 = Inherit` is allowed
/// before `CharacterTemplate::Init()` resolves inheritance).
#[inline]
pub const fn is_compatible_template_sex(template_sex: i32, expected_sex: Option<i32>) -> bool {
    if template_sex < 0 {
        return true;
    }
    match expected_sex {
        Some(exp) if exp >= 0 => template_sex == exp,
        _ => true,
    }
}

unsafe fn is_robot_character(ch: *mut Il2CppObject) -> bool {
    unsafe {
        read_il2cpp_object_class_name(ch)
            .is_some_and(|cls| cls.to_ascii_lowercase().contains("robot"))
    }
}

unsafe fn read_template_label(template: *mut Il2CppObject) -> Option<String> {
    unsafe {
        if !is_unity_object_alive(template) {
            return None;
        }
        read_string_field(
            template,
            offsets::proto::character_template::instance::FIRST_NAME,
        )
        .or_else(|| {
            read_string_field(
                template,
                offsets::proto::character_template::instance::NICK_NAME,
            )
        })
        .or_else(|| read_unity_object_name(template))
    }
}

unsafe fn template_is_compatible_candidate(
    template: *mut Il2CppObject,
    expected_sex: Option<i32>,
) -> bool {
    unsafe {
        if !is_unity_object_alive(template) {
            return false;
        }
        let sex: i32 = read_field(template, offsets::proto::character_template::instance::SEX);
        if !is_compatible_template_sex(sex, expected_sex) {
            return false;
        }
        if let Some(obj_name) = read_unity_object_name(template)
            && !is_compatible_human_preset_name(&obj_name)
        {
            return false;
        }
        if let Some(label) = read_template_label(template)
            && !is_compatible_human_preset_name(&label)
        {
            return false;
        }
        true
    }
}

unsafe fn score_template_match(
    query_lower: &str,
    template: *mut Il2CppObject,
) -> Option<(u8, String)> {
    unsafe {
        let mut candidates: Vec<String> = Vec::with_capacity(4);
        if let Some(first) = read_string_field(
            template,
            offsets::proto::character_template::instance::FIRST_NAME,
        ) && !first.trim().is_empty()
        {
            candidates.push(first.trim().to_string());
        }
        if let Some(nick) = read_string_field(
            template,
            offsets::proto::character_template::instance::NICK_NAME,
        ) && !nick.trim().is_empty()
        {
            candidates.push(nick.trim().to_string());
        }
        if let Some(obj_name) = read_unity_object_name(template) {
            let base = strip_clone_suffix(&obj_name);
            if !base.is_empty() {
                candidates.push(base.to_string());
            }
        }

        let mut best_score = 0u8;
        let mut best_label = String::new();
        for cand in &candidates {
            let cl = cand.to_ascii_lowercase();
            let score = if cl == query_lower {
                100
            } else if cl.starts_with(query_lower) || cl.contains(query_lower) {
                70
            } else {
                0
            };
            if score > best_score {
                best_score = score;
                best_label = cand.clone();
            }
        }
        (best_score > 0).then_some((best_score, best_label))
    }
}

/// Resolve a human `Proto.CharacterTemplate` strictly by the template's OWN `firstName`,
/// `nickName`, and Unity asset `name` — NEVER by `Actor.name` (because `localChar`'s `Actor.name`
/// stays `"SANDY"` even after `localChar.model.template` was swapped to `Kate(Clone)` or
/// `Natalie(Clone)`).
///
/// Priority order:
/// 1. Original immutable (non-`(Clone)`) `CharacterTemplate` assets in `Resources`.
/// 2. Original non-`(Clone)` templates held by non-local human NPCs in `GameManager.characters`.
/// 3. Fallback `(Clone)` templates in `Resources` or non-local NPCs whose OWN identity matches.
unsafe fn resolve_character_template(
    preset_name: &str,
    expected_sex: Option<i32>,
) -> Option<ResolvedTemplate> {
    unsafe {
        let query = preset_name.trim();
        if query.is_empty() || !is_compatible_human_preset_name(query) {
            return None;
        }
        let query_lower = query.to_ascii_lowercase();
        let mut best_original: Option<(u8, ResolvedTemplate)> = None;
        let mut best_clone: Option<(u8, ResolvedTemplate)> = None;

        let mut consider = |tmpl: *mut Il2CppObject| -> bool {
            if !template_is_compatible_candidate(tmpl, expected_sex) {
                return false;
            }
            let asset_name = read_unity_object_name(tmpl).unwrap_or_default();
            let is_clone = is_cloned_template_name(&asset_name);
            if let Some((score, matched)) = score_template_match(&query_lower, tmpl) {
                let slot = if is_clone {
                    &mut best_clone
                } else {
                    &mut best_original
                };
                if slot.as_ref().is_none_or(|(b, _)| score > *b) {
                    *slot = Some((
                        score,
                        ResolvedTemplate {
                            ptr: tmpl,
                            matched_name: matched,
                            asset_name,
                        },
                    ));
                }
                if !is_clone && score == 100 {
                    return true;
                }
            }
            false
        };

        // Pass 1: Search all loaded CharacterTemplate assets in Resources (preferring originals).
        if let Ok(templates) = Resources::find_objects_of_type_all(ProtoCharacterTemplate::META) {
            for tmpl in templates {
                if consider(tmpl) {
                    return best_original.map(|(_, r)| r);
                }
            }
        }

        // Pass 2: If switching back to "Sandy" and no uncloned asset matched with score 100, prefer
        // the pristine base Sandy template snapshotted before any localChar swap.
        if query_lower == "sandy"
            && let Some(pristine) = read_pristine_sandy_template()
            && template_is_compatible_candidate(pristine, expected_sex)
        {
            let asset_name = read_unity_object_name(pristine).unwrap_or_default();
            return Some(ResolvedTemplate {
                ptr: pristine,
                matched_name: "Sandy".to_string(),
                asset_name,
            });
        }

        // Pass 3: Fallback scan over non-local, non-protected human NPCs in GameManager.characters
        // (never aliasing localChar's or a remote clone's mutated template).
        let local_char = read_local_character().unwrap_or(core::ptr::null_mut());
        if let Ok(Some(gm)) = GameManager::instance() {
            let gm_ptr = gm.as_ptr();
            if is_unity_object_alive(gm_ptr) {
                let list_ptr: *mut Il2CppObject =
                    read_field(gm_ptr, offsets::proto::game_manager::instance::CHARACTERS);
                if let Some(list) = Il2CppList::<*mut Il2CppObject>::from_raw(list_ptr) {
                    for &ch in list.as_slice() {
                        if !is_unity_object_alive(ch)
                            || ch == local_char
                            || is_protected_avatar_ptr(ch)
                            || is_robot_character(ch)
                        {
                            continue;
                        }
                        let model: *mut Il2CppObject =
                            read_field(ch, offsets::proto::character::instance::MODEL);
                        if !is_unity_object_alive(model) {
                            continue;
                        }
                        let tmpl: *mut Il2CppObject =
                            read_field(model, offsets::proto::character_model::instance::TEMPLATE);
                        if consider(tmpl) {
                            return best_original.map(|(_, r)| r);
                        }
                    }
                }
            }
        }

        best_original.or(best_clone).map(|(_, r)| r)
    }
}

/// Ensure `cloned_tmpl.skinMaterials (+0x128)` has at least `body.sharedMaterials.Length` slots
/// (typically 18 for G8F with slot `[17]: Genitalia`), padding missing or null slots from the
/// character's existing `body.sharedMaterials` so the groin/pelvis mesh NEVER disappears.
unsafe fn pad_template_skin_materials(
    model: *mut Il2CppObject,
    cloned_tmpl: *mut Il2CppObject,
) -> (usize, usize, Option<*mut Il2CppObject>) {
    unsafe {
        let body: *mut Il2CppObject =
            read_field(model, offsets::proto::character_model::instance::BODY);
        if !is_unity_object_alive(body) {
            return (0, 0, None);
        }
        let body_mats_ptr =
            match METHOD_RENDERER_GET_SHARED_MATERIALS.invoke_instance(body, &mut []) {
                Ok(p) if !p.is_null() => p,
                _ => return (0, 0, None),
            };
        let Some(body_mats) = Il2CppArray::<*mut Il2CppObject>::from_raw(body_mats_ptr) else {
            return (0, 0, None);
        };
        let body_len = body_mats.len();
        let body_slice = body_mats.as_slice();

        let tmpl_mats_ptr: *mut Il2CppObject = read_field(
            cloned_tmpl,
            offsets::proto::character_template::instance::SKIN_MATERIALS,
        );
        let tmpl_arr = Il2CppArray::<*mut Il2CppObject>::from_raw(tmpl_mats_ptr);
        let tmpl_slice: &[*mut Il2CppObject] = match &tmpl_arr {
            Some(a) => a.as_slice(),
            None => &[],
        };
        let tmpl_len = tmpl_slice.len();
        let target_len = pad_skin_materials_len(tmpl_len, body_len);
        if target_len == 0 {
            return (tmpl_len, 0, None);
        }

        let Some(api) = Il2CppApi::get() else {
            return (tmpl_len, tmpl_len, None);
        };
        let Ok(mat_cls) = resolve_class(TYPE_UNITY_MATERIAL) else {
            return (tmpl_len, tmpl_len, None);
        };
        let new_arr = (api.il2cpp_array_new)(mat_cls, target_len);
        if new_arr.is_null() {
            return (tmpl_len, tmpl_len, None);
        }

        let pristine_mats_arr = read_pristine_sandy_materials()
            .and_then(|p| Il2CppArray::<*mut Il2CppObject>::from_raw(p));
        let pristine_slice: &[*mut Il2CppObject] = match &pristine_mats_arr {
            Some(a) => a.as_slice(),
            None => &[],
        };

        let data_base =
            (new_arr as *mut u8).add(size_of::<Il2CppArrayHeader>()) as *mut *mut c_void;
        let fallback_body = tmpl_slice
            .first()
            .copied()
            .filter(|&m| is_unity_object_alive(m))
            .or_else(|| {
                pristine_slice
                    .first()
                    .copied()
                    .filter(|&m| is_unity_object_alive(m))
            })
            .or_else(|| {
                body_slice
                    .first()
                    .copied()
                    .filter(|&m| is_unity_object_alive(m))
            })
            .unwrap_or(core::ptr::null_mut());

        for idx in 0..target_len {
            let chosen = tmpl_slice
                .get(idx)
                .copied()
                .filter(|&m| is_unity_object_alive(m))
                .or_else(|| {
                    pristine_slice
                        .get(idx)
                        .copied()
                        .filter(|&m| is_unity_object_alive(m))
                })
                .or_else(|| {
                    body_slice
                        .get(idx)
                        .copied()
                        .filter(|&m| is_unity_object_alive(m))
                })
                .unwrap_or(fallback_body);
            (api.il2cpp_gc_wbarrier_set_field)(new_arr, data_base.add(idx), chosen as *mut c_void);
        }

        let _ = write_ref_field(
            cloned_tmpl,
            offsets::proto::character_template::instance::SKIN_MATERIALS,
            new_arr,
        );
        (tmpl_len, target_len, Some(new_arr))
    }
}

fn has_custom_tint_or_roughness(appearance: &CharacterAppearance) -> bool {
    let default_tint = [1.0f32, 1.0, 1.0, 1.0];
    let tint_changed = appearance
        .skin_tint
        .iter()
        .zip(default_tint.iter())
        .any(|(a, b)| (a - b).abs() > 1e-3);
    let roughness_changed = (appearance.roughness - 0.5).abs() > 1e-3;
    tint_changed || roughness_changed
}

/// Swap `target_char`'s face, morphs, 18-material-safe skin, and hair/brow/lash items from a
/// privately cloned `Proto.CharacterTemplate` strictly via `il2cpp_runtime_invoke`.
///
/// # Safety
/// Must be called on the Unity main thread with a live `Proto.Character`.
pub(crate) unsafe fn apply_dummy_skin_and_appearance(
    target_char: *mut Il2CppObject,
    preferred_preset: &str,
    appearance: &CharacterAppearance,
) -> Result<String, String> {
    unsafe {
        if !is_unity_object_alive(target_char) {
            return Err(
                "apply_dummy_skin_and_appearance called on null/destroyed character".to_string(),
            );
        }
        if let Some(local_char) = read_local_character() {
            ensure_pristine_local_base_captured(local_char);
        }
        let _guard = SuppressGuard::enter(SuppressCategory::Appearance);
        let _items_guard = SuppressGuard::enter(SuppressCategory::Items);

        let effective_preset = if !appearance.template_name.trim().is_empty() {
            appearance.template_name.trim()
        } else {
            preferred_preset.trim()
        };

        let model: *mut Il2CppObject =
            read_field(target_char, offsets::proto::character::instance::MODEL);
        let mut applied_label = if effective_preset.is_empty() {
            "Sandy".to_string()
        } else {
            effective_preset.to_string()
        };

        if is_unity_object_alive(model) && !effective_preset.is_empty() {
            let base_tmpl: *mut Il2CppObject =
                read_field(model, offsets::proto::character_model::instance::TEMPLATE);
            let expected_sex = if is_unity_object_alive(base_tmpl) {
                let s: i32 =
                    read_field(base_tmpl, offsets::proto::character_template::instance::SEX);
                (s >= 0).then_some(s)
            } else {
                None
            };

            if let Some(resolved) = resolve_character_template(effective_preset, expected_sex) {
                match clone_unity_object(resolved.ptr) {
                    Ok(cloned_tmpl) => {
                        let _ =
                            METHOD_CHARACTER_TEMPLATE_INIT.invoke_instance(cloned_tmpl, &mut []);
                        let resolved_sex: i32 = read_field(
                            cloned_tmpl,
                            offsets::proto::character_template::instance::SEX,
                        );
                        if !is_compatible_template_sex(resolved_sex, expected_sex) {
                            log_warn_host(
                                "mp-avatar",
                                format!(
                                    "rejected preset '{}' (sex={resolved_sex}, expected={expected_sex:?})",
                                    resolved.matched_name
                                ),
                            );
                            let _ =
                                METHOD_OBJECT_DESTROY.invoke_static(&mut il2cpp_args![cloned_tmpl]);
                        } else {
                            let (raw_mats, padded_mats, padded_arr) =
                                pad_template_skin_materials(model, cloned_tmpl);
                            write_ref_field(
                                model,
                                offsets::proto::character_model::instance::TEMPLATE,
                                cloned_tmpl,
                            )?;

                            let blend_shapes: *mut Il2CppObject = read_field(
                                target_char,
                                offsets::proto::character::instance::BLEND_SHAPES_CONTROLLER,
                            );
                            if is_unity_object_alive(blend_shapes) {
                                let mut zero: f32 = 0.0;
                                let _ = METHOD_BLEND_SHAPES_RESET_ALL
                                    .invoke_instance(blend_shapes, &mut il2cpp_args![&mut zero]);
                            }

                            let _ =
                                METHOD_CHARACTER_MODEL_APPLY_MORPHS.invoke_instance(model, &mut []);
                            let _ =
                                METHOD_CHARACTER_MODEL_APPLY_SKIN.invoke_instance(model, &mut []);
                            write_value_field::<u8>(model, OFFSET_CHARACTER_MODEL_TEMPLATE_SET, 1);

                            if let Some(arr_ptr) = padded_arr {
                                let body: *mut Il2CppObject = read_field(
                                    model,
                                    offsets::proto::character_model::instance::BODY,
                                );
                                if is_unity_object_alive(body) {
                                    let after_len = METHOD_RENDERER_GET_SHARED_MATERIALS
                                        .invoke_instance(body, &mut [])
                                        .ok()
                                        .and_then(|p| Il2CppArray::<*mut Il2CppObject>::from_raw(p))
                                        .map_or(0, |a| a.len());
                                    if after_len < padded_mats {
                                        let _ = METHOD_RENDERER_SET_SHARED_MATERIALS
                                            .invoke_instance(body, &mut il2cpp_args![arr_ptr]);
                                    }
                                }
                            }

                            let (hair_removed, hair_kits_unpacked) =
                                swap_hair_and_face_items(target_char, cloned_tmpl);
                            let local_char =
                                read_local_character().unwrap_or(core::ptr::null_mut());
                            let _ =
                                crate::avatar::cloth_physics::stabilize_hair_cloth_under_character(
                                    target_char,
                                    local_char,
                                    true,
                                );

                            applied_label = resolved.matched_name;
                            log_info_host(
                                "mp-avatar",
                                format!(
                                    "applied skin preset '{applied_label}' (asset='{}') on char=0x{:X}: sex={resolved_sex}, materials={raw_mats}->{padded_mats}, hair_removed={hair_removed}, hair_kits_unpacked={hair_kits_unpacked}",
                                    resolved.asset_name, target_char as usize
                                ),
                            );
                        }
                    }
                    Err(err) => {
                        log_warn_host(
                            "mp-avatar",
                            format!(
                                "failed to clone CharacterTemplate '{effective_preset}': {err}"
                            ),
                        );
                    }
                }
            } else {
                log_warn_host(
                    "mp-avatar",
                    format!(
                        "compatible human CharacterTemplate '{effective_preset}' not found; keeping base appearance"
                    ),
                );
            }
        }

        if has_custom_tint_or_roughness(appearance) {
            let _ = apply_character_appearance(target_char, appearance);
        }

        Ok(applied_label)
    }
}
