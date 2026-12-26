//! Cached IL2CPP `MethodInfo` wrappers invoked strictly via `il2cpp_runtime_invoke`.
//!
//! Trapping every managed Unity/Proto invocation through `il2cpp_runtime_invoke` ensures C#
//! exceptions are returned as `*mut Il2CppException` instead of unwinding C++ SEH across Rust FFI.

use crate::avatar::is_unity_object_alive;
use crate::plugin::log_warn_host;
use core::ffi::c_void;
use core::mem::size_of;
use fots_modloader_il2cpp::{
    Il2CppApi, Il2CppException, Il2CppObject, Il2CppString as RawIl2CppString, MethodInfo,
};
use fots_modloader_sdk::generated::{TypeMeta, types};
use fots_modloader_sdk::il2cpp::{Il2CppString, read_field, resolve_class};
use std::sync::atomic::{AtomicPtr, Ordering};

/// `UnityEngine.Material` metadata for `il2cpp_array_new` material padding.
pub const TYPE_UNITY_MATERIAL: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "Material",
    typedef_index: 9834,
};

/// `System.String` metadata for empty `string[]` allocations in `Item::RemoveItem`.
pub const TYPE_SYSTEM_STRING: TypeMeta = TypeMeta {
    assembly: "mscorlib.dll",
    namespace: "System",
    name: "String",
    typedef_index: 0,
};

/// Verified managed parameter counts (`arity - 1` for instance methods, `arity` for static methods)
/// for `il2cpp_class_get_method_from_name` lookups.
pub const ARGS_DOOR_UNLOCK: i32 = 1;
pub const ARGS_DOOR_LOCK: i32 = 1;
pub const ARGS_DOOR_START_OPEN: i32 = 2;
pub const ARGS_DOOR_START_CLOSE: i32 = 2;
pub const ARGS_ELEVATOR_CALL: i32 = 2;
pub const ARGS_ELEVATOR_START_MOVING: i32 = 0;
pub const ARGS_CHARACTER_TELEPORT: i32 = 4;
pub const ARGS_CHARACTER_SET_ACTIVE: i32 = 1;
pub const ARGS_CHARACTER_UPDATE_ANIMATOR: i32 = 2;
pub const ARGS_CHARACTER_DEACTIVATE_CARRIER_HANDLES: i32 = 0;
pub const ARGS_GAME_MANAGER_LOAD_GAME: i32 = 1;
pub const ARGS_GAME_MANAGER_GO_TO_MAIN_MENU: i32 = 0;
pub const ARGS_SESSION_SAVE_TO_DISK: i32 = 2;
pub const ARGS_ACTOR_GET_NAME: i32 = 0;

// Dummy-clone, Unity hierarchy, and CharacterModel skin/morph swap parameter counts.
pub const ARGS_OBJECT_INSTANTIATE_POS_ROT: i32 = 3;
pub const ARGS_OBJECT_INSTANTIATE_SINGLE: i32 = 1;
pub const ARGS_OBJECT_DONT_DESTROY_ON_LOAD: i32 = 1;
pub const ARGS_OBJECT_DESTROY: i32 = 1;
pub const ARGS_GAME_OBJECT_GET_COMPONENT_IN_CHILDREN: i32 = 2;
pub const ARGS_GAME_OBJECT_GET_COMPONENT: i32 = 1;
pub const ARGS_BEHAVIOUR_SET_ENABLED: i32 = 1;
pub const ARGS_RIGIDBODY_SET_IS_KINEMATIC: i32 = 1;
pub const ARGS_RIGIDBODY_GET_VELOCITY: i32 = 0;
pub const ARGS_ANIMATOR_SET_APPLY_ROOT_MOTION: i32 = 1;
pub const ARGS_ANIMATOR_SET_FLOAT_ID: i32 = 2;
pub const ARGS_RENDERER_GET_SHARED_MATERIALS: i32 = 0;
pub const ARGS_RENDERER_SET_SHARED_MATERIALS: i32 = 1;
pub const ARGS_CHARACTER_MODEL_APPLY_MORPHS: i32 = 0;
pub const ARGS_CHARACTER_MODEL_APPLY_SKIN: i32 = 0;
pub const ARGS_CHARACTER_MODEL_SET_TEMPLATE: i32 = 3;
pub const ARGS_CHARACTER_MODEL_SET_MATERIAL_TINT: i32 = 2;
pub const ARGS_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS: i32 = 2;
pub const ARGS_BLEND_SHAPES_RESET_ALL: i32 = 1;
pub const ARGS_CHARACTER_TEMPLATE_INIT: i32 = 0;
pub const ARGS_ITEM_KIT_UNPACK: i32 = 1;
pub const ARGS_ITEM_REMOVE_ITEM: i32 = 2;
pub const ARGS_ITEM_DO_DESTROY: i32 = 0;

fn log_warn_both(tag: &str, msg: &str) {
    log_warn_host(tag, msg);
}

unsafe fn format_il2cpp_exception(api: &Il2CppApi, exc: *mut Il2CppException) -> String {
    unsafe {
        if exc.is_null() {
            return "UnknownException".to_string();
        }
        let exc_cls = (api.il2cpp_object_get_class)(exc as *const Il2CppObject);
        let cls_name = if !exc_cls.is_null() {
            let raw = (api.il2cpp_class_get_name)(exc_cls);
            if !raw.is_null() {
                core::ffi::CStr::from_ptr(raw)
                    .to_string_lossy()
                    .into_owned()
            } else {
                "Exception".to_string()
            }
        } else {
            "Exception".to_string()
        };
        let mut msg_text = String::new();
        let mut stack_text = String::new();
        if !exc_cls.is_null() {
            let f = (api.il2cpp_class_get_field_from_name)(exc_cls, c"_message".as_ptr());
            if !f.is_null() {
                let off = (api.il2cpp_field_get_offset)(f);
                if off >= size_of::<Il2CppObject>() {
                    let s_ptr: *mut RawIl2CppString = read_field(exc as *const Il2CppObject, off);
                    if let Some(s) = Il2CppString::from_raw(s_ptr) {
                        msg_text = s.to_rust_string();
                    }
                }
            }
            let get_st =
                (api.il2cpp_class_get_method_from_name)(exc_cls, c"get_StackTrace".as_ptr(), 0);
            if !get_st.is_null() {
                let mut inner_exc: *mut Il2CppException = core::ptr::null_mut();
                let st_obj = (api.il2cpp_runtime_invoke)(
                    get_st,
                    exc as *mut c_void,
                    core::ptr::null_mut(),
                    &mut inner_exc,
                );
                if inner_exc.is_null()
                    && !st_obj.is_null()
                    && let Some(s) = Il2CppString::from_raw(st_obj as *mut RawIl2CppString)
                {
                    stack_text = s
                        .to_rust_string()
                        .lines()
                        .take(4)
                        .map(str::trim)
                        .collect::<Vec<_>>()
                        .join(" | ");
                }
            }
        }
        match (msg_text.is_empty(), stack_text.is_empty()) {
            (true, true) => cls_name,
            (false, true) => format!("{cls_name}: {msg_text}"),
            (true, false) => format!("{cls_name} [{stack_text}]"),
            (false, false) => format!("{cls_name}: {msg_text} [{stack_text}]"),
        }
    }
}

/// Lazily resolved and cached IL2CPP `MethodInfo` invoked strictly via `il2cpp_runtime_invoke`.
pub(crate) struct CachedMethod {
    pub class_meta: TypeMeta,
    pub method_name: &'static [u8],
    pub args_count: i32,
    pub label: &'static str,
    cached: AtomicPtr<MethodInfo>,
}

impl CachedMethod {
    pub const fn new(
        class_meta: TypeMeta,
        method_name: &'static [u8],
        args_count: i32,
        label: &'static str,
    ) -> Self {
        Self {
            class_meta,
            method_name,
            args_count,
            label,
            cached: AtomicPtr::new(core::ptr::null_mut()),
        }
    }

    /// Resolve and cache the `MethodInfo*` once via `resolve_class` + `il2cpp_class_get_method_from_name`.
    pub unsafe fn resolve(&self, api: &Il2CppApi) -> Result<*const MethodInfo, String> {
        unsafe {
            let ptr = self.cached.load(Ordering::Acquire);
            if !ptr.is_null() {
                return Ok(ptr as *const MethodInfo);
            }
            let klass = resolve_class(self.class_meta)
                .map_err(|e| format!("{}: class lookup failed: {e}", self.label))?;
            let method = (api.il2cpp_class_get_method_from_name)(
                klass,
                self.method_name.as_ptr() as *const i8,
                self.args_count,
            );
            if method.is_null() {
                return Err(format!(
                    "{}: il2cpp_class_get_method_from_name(args={}) returned null",
                    self.label, self.args_count
                ));
            }
            self.cached
                .store(method as *mut MethodInfo, Ordering::Release);
            Ok(method)
        }
    }

    /// Invoke this instance method via `il2cpp_runtime_invoke` on a live Unity object.
    pub unsafe fn invoke_instance(
        &self,
        instance: *mut Il2CppObject,
        params: &mut [*mut c_void],
    ) -> Result<*mut Il2CppObject, String> {
        unsafe {
            if !is_unity_object_alive(instance) {
                let msg = format!("{}: skipped on null/destroyed Unity object", self.label);
                log_warn_both("mp-sync", &msg);
                return Err(msg);
            }
            let api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
            let method = match self.resolve(api) {
                Ok(m) => m,
                Err(err) => {
                    log_warn_both("mp-sync", &err);
                    return Err(err);
                }
            };
            invoke_raw(api, method, instance as *mut c_void, params, self.label)
        }
    }

    /// Invoke this static method via `il2cpp_runtime_invoke` (`obj = null`).
    pub unsafe fn invoke_static(
        &self,
        params: &mut [*mut c_void],
    ) -> Result<*mut Il2CppObject, String> {
        unsafe {
            let api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
            let method = match self.resolve(api) {
                Ok(m) => m,
                Err(err) => {
                    log_warn_both("mp-sync", &err);
                    return Err(err);
                }
            };
            invoke_raw(api, method, core::ptr::null_mut(), params, self.label)
        }
    }

    /// Invoke this static method only if its resolved `MethodInfo.methodPointer` matches `expected_rva`.
    pub unsafe fn invoke_static_verified_rva(
        &self,
        expected_rva: usize,
        params: &mut [*mut c_void],
    ) -> Result<*mut Il2CppObject, String> {
        unsafe {
            let api = Il2CppApi::get().ok_or_else(|| "Il2CppApi not initialized".to_string())?;
            let method = match self.resolve(api) {
                Ok(m) => m,
                Err(err) => {
                    log_warn_both("mp-sync", &err);
                    return Err(err);
                }
            };
            let method_ptr = *(method as *const usize);
            let expected_ptr = api.rva_ptr(expected_rva) as usize;
            if method_ptr != expected_ptr {
                let msg = format!(
                    "{}: resolved overload mismatch (got 0x{method_ptr:X}, expected 0x{expected_ptr:X})",
                    self.label
                );
                log_warn_both("mp-sync", &msg);
                return Err(msg);
            }
            invoke_raw(api, method, core::ptr::null_mut(), params, self.label)
        }
    }
}

/// Invoke an instance method looked up dynamically on `instance`'s runtime IL2CPP class via
/// `il2cpp_runtime_invoke` (used for third-party plugin types such as `Brain` / `BehaviorTree`).
pub(crate) unsafe fn invoke_raw(
    api: &Il2CppApi,
    method: *const MethodInfo,
    obj: *mut c_void,
    params: &mut [*mut c_void],
    label: &str,
) -> Result<*mut Il2CppObject, String> {
    unsafe {
        let params_ptr = if params.is_empty() {
            core::ptr::null_mut()
        } else {
            params.as_mut_ptr()
        };
        let mut exc: *mut Il2CppException = core::ptr::null_mut();
        let ret = (api.il2cpp_runtime_invoke)(method, obj, params_ptr, &mut exc);
        if !exc.is_null() {
            let detail = format_il2cpp_exception(api, exc);
            let msg = format!("{label}: managed exception caught: {detail}");
            log_warn_both("mp-sync", &msg);
            return Err(msg);
        }
        Ok(ret)
    }
}

pub(crate) static METHOD_DOOR_UNLOCK: CachedMethod = CachedMethod::new(
    types::proto::DOOR,
    b"Unlock\0",
    ARGS_DOOR_UNLOCK,
    "Proto.Door::Unlock",
);
pub(crate) static METHOD_DOOR_LOCK: CachedMethod = CachedMethod::new(
    types::proto::DOOR,
    b"Lock\0",
    ARGS_DOOR_LOCK,
    "Proto.Door::Lock",
);
pub(crate) static METHOD_DOOR_START_OPEN: CachedMethod = CachedMethod::new(
    types::proto::DOOR,
    b"StartOpen\0",
    ARGS_DOOR_START_OPEN,
    "Proto.Door::StartOpen",
);
pub(crate) static METHOD_DOOR_START_CLOSE: CachedMethod = CachedMethod::new(
    types::proto::DOOR,
    b"StartClose\0",
    ARGS_DOOR_START_CLOSE,
    "Proto.Door::StartClose",
);
pub(crate) static METHOD_ELEVATOR_CALL: CachedMethod = CachedMethod::new(
    types::proto::ELEVATOR,
    b"Call\0",
    ARGS_ELEVATOR_CALL,
    "Proto.Elevator::Call",
);
pub(crate) static METHOD_ELEVATOR_START_MOVING: CachedMethod = CachedMethod::new(
    types::proto::ELEVATOR,
    b"StartMoving\0",
    ARGS_ELEVATOR_START_MOVING,
    "Proto.Elevator::StartMoving",
);
pub(crate) static METHOD_GAME_MANAGER_LOAD_GAME: CachedMethod = CachedMethod::new(
    types::proto::GAME_MANAGER,
    b"LoadGame\0",
    ARGS_GAME_MANAGER_LOAD_GAME,
    "Proto.GameManager::LoadGame",
);
pub(crate) static METHOD_GAME_MANAGER_GO_TO_MAIN_MENU: CachedMethod = CachedMethod::new(
    types::proto::GAME_MANAGER,
    b"GoToMainMenu\0",
    ARGS_GAME_MANAGER_GO_TO_MAIN_MENU,
    "Proto.GameManager::GoToMainMenu",
);
pub(crate) static METHOD_SESSION_SAVE_TO_DISK: CachedMethod = CachedMethod::new(
    types::proto::SESSION,
    b"SaveToDisk\0",
    ARGS_SESSION_SAVE_TO_DISK,
    "Proto.Session::SaveToDisk",
);
pub(crate) static METHOD_ACTOR_GET_NAME: CachedMethod = CachedMethod::new(
    types::proto::ACTOR,
    b"get_Name\0",
    ARGS_ACTOR_GET_NAME,
    "Proto.Actor::get_Name",
);
pub(crate) static METHOD_CHARACTER_TELEPORT: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER,
    b"Teleport\0",
    ARGS_CHARACTER_TELEPORT,
    "Proto.Character::Teleport",
);
pub(crate) static METHOD_CHARACTER_SET_ACTIVE: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER,
    b"SetActive\0",
    ARGS_CHARACTER_SET_ACTIVE,
    "Proto.Character::SetActive",
);
pub(crate) static METHOD_CHARACTER_UPDATE_ANIMATOR: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER,
    b"UpdateAnimator\0",
    ARGS_CHARACTER_UPDATE_ANIMATOR,
    "Proto.Character::UpdateAnimator",
);
pub(crate) static METHOD_OBJECT_INSTANTIATE_POS_ROT: CachedMethod = CachedMethod::new(
    types::unity_engine::OBJECT,
    b"Instantiate\0",
    ARGS_OBJECT_INSTANTIATE_POS_ROT,
    "UnityEngine.Object::Instantiate(Object,Vector3,Quaternion)",
);
pub(crate) static METHOD_OBJECT_INSTANTIATE_SINGLE: CachedMethod = CachedMethod::new(
    types::unity_engine::OBJECT,
    b"Instantiate\0",
    ARGS_OBJECT_INSTANTIATE_SINGLE,
    "UnityEngine.Object::Instantiate(Object)",
);
pub(crate) static METHOD_OBJECT_DONT_DESTROY_ON_LOAD: CachedMethod = CachedMethod::new(
    types::unity_engine::OBJECT,
    b"DontDestroyOnLoad\0",
    ARGS_OBJECT_DONT_DESTROY_ON_LOAD,
    "UnityEngine.Object::DontDestroyOnLoad",
);
pub(crate) static METHOD_OBJECT_DESTROY: CachedMethod = CachedMethod::new(
    types::unity_engine::OBJECT,
    b"Destroy\0",
    ARGS_OBJECT_DESTROY,
    "UnityEngine.Object::Destroy",
);
pub(crate) static METHOD_GAME_OBJECT_GET_COMPONENT: CachedMethod = CachedMethod::new(
    types::unity_engine::GAME_OBJECT,
    b"GetComponent\0",
    ARGS_GAME_OBJECT_GET_COMPONENT,
    "UnityEngine.GameObject::GetComponent",
);
pub(crate) static METHOD_RIGIDBODY_SET_IS_KINEMATIC: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"set_isKinematic\0",
    ARGS_RIGIDBODY_SET_IS_KINEMATIC,
    "UnityEngine.Rigidbody::set_isKinematic",
);
pub(crate) static METHOD_ANIMATOR_SET_APPLY_ROOT_MOTION: CachedMethod = CachedMethod::new(
    types::unity_engine::ANIMATOR,
    b"set_applyRootMotion\0",
    ARGS_ANIMATOR_SET_APPLY_ROOT_MOTION,
    "UnityEngine.Animator::set_applyRootMotion",
);
pub(crate) static METHOD_CHARACTER_MODEL_APPLY_MORPHS: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER_MODEL,
    b"ApplyCharacterMorphs\0",
    ARGS_CHARACTER_MODEL_APPLY_MORPHS,
    "Proto.CharacterModel::ApplyCharacterMorphs",
);
pub(crate) static METHOD_CHARACTER_MODEL_APPLY_SKIN: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER_MODEL,
    b"ApplyCharacterSkin\0",
    ARGS_CHARACTER_MODEL_APPLY_SKIN,
    "Proto.CharacterModel::ApplyCharacterSkin",
);
pub(crate) static METHOD_CHARACTER_MODEL_SET_TEMPLATE: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER_MODEL,
    b"SetCharacterTemplate\0",
    ARGS_CHARACTER_MODEL_SET_TEMPLATE,
    "Proto.CharacterModel::SetCharacterTemplate",
);
pub(crate) static METHOD_CHARACTER_MODEL_SET_MATERIAL_TINT: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER_MODEL,
    b"SetMaterialTint\0",
    ARGS_CHARACTER_MODEL_SET_MATERIAL_TINT,
    "Proto.CharacterModel::SetMaterialTint",
);
pub(crate) static METHOD_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER_MODEL,
    b"SetMaterialRoughness\0",
    ARGS_CHARACTER_MODEL_SET_MATERIAL_ROUGHNESS,
    "Proto.CharacterModel::SetMaterialRoughness",
);
pub(crate) static METHOD_BLEND_SHAPES_RESET_ALL: CachedMethod = CachedMethod::new(
    types::proto::BLEND_SHAPES_CONTROLLER,
    b"ResetAllBlendShapes\0",
    ARGS_BLEND_SHAPES_RESET_ALL,
    "Proto.BlendShapesController::ResetAllBlendShapes",
);
pub(crate) static METHOD_CHARACTER_TEMPLATE_INIT: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER_TEMPLATE,
    b"Init\0",
    ARGS_CHARACTER_TEMPLATE_INIT,
    "Proto.CharacterTemplate::Init",
);
pub(crate) static METHOD_CHARACTER_DEACTIVATE_CARRIER_HANDLES: CachedMethod = CachedMethod::new(
    types::proto::CHARACTER,
    b"DeactivateCarrierHandles\0",
    ARGS_CHARACTER_DEACTIVATE_CARRIER_HANDLES,
    "Proto.Character::DeactivateCarrierHandles",
);
pub(crate) static METHOD_RENDERER_GET_SHARED_MATERIALS: CachedMethod = CachedMethod::new(
    types::unity_engine::RENDERER,
    b"get_sharedMaterials\0",
    ARGS_RENDERER_GET_SHARED_MATERIALS,
    "UnityEngine.Renderer::get_sharedMaterials",
);
pub(crate) static METHOD_RENDERER_SET_SHARED_MATERIALS: CachedMethod = CachedMethod::new(
    types::unity_engine::RENDERER,
    b"set_sharedMaterials\0",
    ARGS_RENDERER_SET_SHARED_MATERIALS,
    "UnityEngine.Renderer::set_sharedMaterials",
);
pub(crate) static METHOD_ITEM_KIT_UNPACK: CachedMethod = CachedMethod::new(
    types::proto::ITEM_KIT,
    b"Unpack\0",
    ARGS_ITEM_KIT_UNPACK,
    "Proto.ItemKit::Unpack",
);
pub(crate) static METHOD_ITEM_REMOVE_ITEM: CachedMethod = CachedMethod::new(
    types::proto::ITEM,
    b"RemoveItem\0",
    ARGS_ITEM_REMOVE_ITEM,
    "Proto.Item::RemoveItem",
);
pub(crate) static METHOD_ITEM_DO_DESTROY: CachedMethod = CachedMethod::new(
    types::proto::ITEM,
    b"DoDestroy\0",
    ARGS_ITEM_DO_DESTROY,
    "Proto.Item::DoDestroy",
);
pub(crate) static METHOD_RIGIDBODY_GET_VELOCITY: CachedMethod = CachedMethod::new(
    types::unity_engine::RIGIDBODY,
    b"get_velocity\0",
    ARGS_RIGIDBODY_GET_VELOCITY,
    "UnityEngine.Rigidbody::get_velocity",
);
/// `RealisticEyeMovements.EyeAndHeadAnimator` (`Assembly-CSharp.dll`, TypeDefIndex 3273).
pub const TYPE_EYE_AND_HEAD_ANIMATOR: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "RealisticEyeMovements",
    name: "EyeAndHeadAnimator",
    typedef_index: 3273,
};
/// `UnityEngine.Camera` (`UnityEngine.CoreModule.dll`, TypeDefIndex 9782).
pub const TYPE_UNITY_CAMERA: TypeMeta = TypeMeta {
    assembly: "UnityEngine.CoreModule.dll",
    namespace: "UnityEngine",
    name: "Camera",
    typedef_index: 9782,
};
/// Verified `RealisticEyeMovements.EyeAndHeadAnimator::GetHeadDirection()` RVA (`dump.cs` L126219).
pub const RVA_EHA_GET_HEAD_DIRECTION: usize = 0xA09530;
/// Verified `UnityEngine.Camera::get_main()` RVA (`dump.cs` L532968).
pub const RVA_CAMERA_GET_MAIN: usize = 0x2AE6510;
pub const ARGS_EHA_GET_HEAD_DIRECTION: i32 = 0;
pub const ARGS_CAMERA_GET_MAIN: i32 = 0;

pub(crate) static METHOD_ANIMATOR_SET_FLOAT_ID: CachedMethod = CachedMethod::new(
    types::unity_engine::ANIMATOR,
    b"SetFloatID\0",
    ARGS_ANIMATOR_SET_FLOAT_ID,
    "UnityEngine.Animator::SetFloatID",
);
pub(crate) static METHOD_EHA_GET_HEAD_DIRECTION:
    fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod =
    fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod::new(
        TYPE_EYE_AND_HEAD_ANIMATOR,
        b"GetHeadDirection\0",
        ARGS_EHA_GET_HEAD_DIRECTION,
        RVA_EHA_GET_HEAD_DIRECTION,
        "RealisticEyeMovements.EyeAndHeadAnimator::GetHeadDirection",
    );
/// Verified `Proto.Character::GetSpeechClarity()` RVA (`dump.cs` L72507, invoke-only).
pub const RVA_CHARACTER_GET_SPEECH_CLARITY: usize = 0x734D00;
pub const ARGS_CHARACTER_GET_SPEECH_CLARITY: i32 = 0;

pub(crate) static METHOD_CAMERA_GET_MAIN: fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod =
    fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod::new(
        TYPE_UNITY_CAMERA,
        b"get_main\0",
        ARGS_CAMERA_GET_MAIN,
        RVA_CAMERA_GET_MAIN,
        "UnityEngine.Camera::get_main",
    );
pub(crate) static METHOD_CHARACTER_GET_SPEECH_CLARITY:
    fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod =
    fots_modloader_sdk::il2cpp::invoke::CachedRvaMethod::new(
        types::proto::CHARACTER,
        b"GetSpeechClarity\0",
        ARGS_CHARACTER_GET_SPEECH_CLARITY,
        RVA_CHARACTER_GET_SPEECH_CLARITY,
        "Proto.Character::GetSpeechClarity",
    );
