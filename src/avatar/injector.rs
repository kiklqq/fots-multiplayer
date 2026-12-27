//! Handheld Bio-Injector (`Sci-Fi Handlight` / `drive_spinning_orbit`) timed physiological
//! effect ramps (Sedative, Stimulant, Aphrodisiac) on `localChar` (`#447`).

use crate::avatar::clone_traits::OFFSET_TRAIT_VALUE;
use crate::avatar::devices::{
    METHOD_ITEM_ZAPPER_DAMAGE, METHOD_ITEM_ZAPPER_GET_EFFECT, OFFSET_ITEM_ZAPPER_LONG_EFFECTS,
    TYPE_ITEM_ZAPPER, force_stop_item_zapper, play_zapper_sfx_on_character,
};
use crate::avatar::expressions::{TYPE_BODY_FULL, TYPE_FACIAL_FULL};
use crate::avatar::vitals::{
    OFFSET_CHARACTER_MODEL_COMFORT, OFFSET_CHARACTER_MODEL_FOCUS, OFFSET_CHARACTER_MODEL_HEALTH,
    OFFSET_CHARACTER_MODEL_STAMINA, OFFSET_CHARACTER_MODEL_SWEAT, RVA_CHARACTER_UPDATE_SKIN_SHINE,
};
use crate::plugin::log_info_host;
use crate::protocol::{InjectorMode, ShockCommand};
use core::ffi::c_void;
use fots_modloader_il2cpp::Il2CppObject;
use fots_modloader_sdk::generated::{TypeMeta, offsets, types};
use fots_modloader_sdk::il2cpp::{CachedRvaMethod, GcHandle, read_field};
use fots_modloader_sdk::il2cpp_args;
use fots_modloader_sdk::unity::{Resources, create_il2cpp_string, is_unity_object_alive};
use std::sync::{Mutex, OnceLock};

/// Verified `Proto.Trait` metadata (`dump.cs`).
pub const TYPE_PROTO_TRAIT: TypeMeta = TypeMeta {
    assembly: "Assembly-CSharp.dll",
    namespace: "Proto",
    name: "Trait",
    typedef_index: 2783,
};

/// Verified non-ICF (`count=1`) RVAs for Bio-Injector & egg-shock reactions (`#438`, `#598`).
pub const RVA_TRAIT_MODIFY: usize = 0x8F8780;
pub const RVA_TRAIT_SET_VALUE: usize = 0x8F8E80;
pub const RVA_CHARACTER_MODEL_STIMULATE: usize = 0x77CB70;
pub const RVA_CHARACTER_START_BODY_EXPRESSION: usize = 0x75BE90;
pub const RVA_CHARACTER_STOP_BODY_EXPRESSION: usize = 0x75DFD0;
pub const RVA_CHARACTER_PLAY_DAMAGE_SOUND: usize = 0x745890;
pub const RVA_CHARACTER_PLAY_DAMAGE_COMMENT: usize = 0x745430;

/// Bio-Injector effect durations & per-second rates (`#447`).
pub const SEDATIVE_DURATION_SECS: f32 = 18.0;
pub const APHRODISIAC_DURATION_SECS: f32 = 90.0;
pub const SEDATIVE_STAMINA_RATE: f32 = -0.045;
pub const SEDATIVE_FOCUS_RATE: f32 = -0.065;
pub const SEDATIVE_FOCUS_LIMIT: f32 = -0.35;
pub const APHRODISIAC_STIMULATE_RATE: f32 = 0.015;
pub const APHRODISIAC_MAX_PLEASURE: f32 = 0.92;
pub const APHRODISIAC_SWEAT_RATE: f32 = 0.01;
pub const APHRODISIAC_SWEAT_LIMIT: f32 = 0.85;
pub const INJECTOR_SKIN_SHINE_INTERVAL_SECS: f32 = 1.5;

static METHOD_TRAIT_MODIFY: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_TRAIT,
    b"Modify\0",
    2,
    RVA_TRAIT_MODIFY,
    "Proto.Trait::Modify(float, float)",
);
static METHOD_TRAIT_SET_VALUE: CachedRvaMethod = CachedRvaMethod::new(
    TYPE_PROTO_TRAIT,
    b"set_Value\0",
    1,
    RVA_TRAIT_SET_VALUE,
    "Proto.Trait::set_Value(float)",
);
static METHOD_MODEL_STIMULATE: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER_MODEL,
    b"Stimulate\0",
    2,
    RVA_CHARACTER_MODEL_STIMULATE,
    "Proto.CharacterModel::Stimulate",
);
static METHOD_CHAR_UPDATE_SKIN_SHINE_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"UpdateSkinShine\0",
    0,
    RVA_CHARACTER_UPDATE_SKIN_SHINE,
    "Proto.Character::UpdateSkinShine",
);
static METHOD_CHAR_START_BODY_EXPRESSION_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"StartBodyExpression\0",
    8,
    RVA_CHARACTER_START_BODY_EXPRESSION,
    "Proto.Character::StartBodyExpression(8)",
);
static METHOD_CHAR_STOP_BODY_EXPRESSION_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"StopBodyExpression\0",
    2,
    RVA_CHARACTER_STOP_BODY_EXPRESSION,
    "Proto.Character::StopBodyExpression(2)",
);
static METHOD_CHAR_PLAY_DAMAGE_SOUND_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"PlayDamageSound\0",
    3,
    RVA_CHARACTER_PLAY_DAMAGE_SOUND,
    "Proto.Character::PlayDamageSound",
);
static METHOD_CHAR_PLAY_DAMAGE_COMMENT_DEV: CachedRvaMethod = CachedRvaMethod::new(
    types::proto::CHARACTER,
    b"PlayDamageComment\0",
    5,
    RVA_CHARACTER_PLAY_DAMAGE_COMMENT,
    "Proto.Character::PlayDamageComment",
);

/// Active timed Bio-Injector effect timers on `localChar` (`#447`).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ActiveInjectorEffects {
    pub sedative_remaining_secs: f32,
    pub aphrodisiac_remaining_secs: f32,
    pub skin_shine_accum_secs: f32,
}

/// Pure per-tick physiological deltas emitted by [`ActiveInjectorEffects::step`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct InjectorTickOutput {
    pub stamina_delta: f32,
    pub focus_delta: f32,
    pub stimulate_amount: f32,
    pub sweat_delta: f32,
    pub update_skin_shine: bool,
}

impl ActiveInjectorEffects {
    pub const fn new() -> Self {
        Self {
            sedative_remaining_secs: 0.0,
            aphrodisiac_remaining_secs: 0.0,
            skin_shine_accum_secs: 0.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.sedative_remaining_secs > 0.0 || self.aphrodisiac_remaining_secs > 0.0
    }

    pub fn trigger(&mut self, mode: InjectorMode) {
        match mode {
            InjectorMode::Sedative => {
                self.sedative_remaining_secs = SEDATIVE_DURATION_SECS;
            }
            InjectorMode::Stimulant => {
                self.sedative_remaining_secs = 0.0;
            }
            InjectorMode::Aphrodisiac => {
                self.aphrodisiac_remaining_secs = APHRODISIAC_DURATION_SECS;
                self.skin_shine_accum_secs = 0.0;
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// Advance active Sedative / Aphrodisiac timers by `dt_secs` and return exact deltas to apply.
    pub fn step(&mut self, dt_secs: f32) -> InjectorTickOutput {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return InjectorTickOutput::default();
        }
        let dt = dt_secs.clamp(0.0, 0.25);
        let mut out = InjectorTickOutput::default();

        if self.sedative_remaining_secs > 0.0 {
            let step_dt = dt.min(self.sedative_remaining_secs);
            self.sedative_remaining_secs = (self.sedative_remaining_secs - step_dt).max(0.0);
            out.stamina_delta = SEDATIVE_STAMINA_RATE * step_dt;
            out.focus_delta = SEDATIVE_FOCUS_RATE * step_dt;
        }

        if self.aphrodisiac_remaining_secs > 0.0 {
            let step_dt = dt.min(self.aphrodisiac_remaining_secs);
            self.aphrodisiac_remaining_secs = (self.aphrodisiac_remaining_secs - step_dt).max(0.0);
            out.stimulate_amount = APHRODISIAC_STIMULATE_RATE * step_dt;
            out.sweat_delta = APHRODISIAC_SWEAT_RATE * step_dt;
            self.skin_shine_accum_secs += step_dt;
            if self.skin_shine_accum_secs >= INJECTOR_SKIN_SHINE_INTERVAL_SECS
                || self.aphrodisiac_remaining_secs <= 0.0
            {
                self.skin_shine_accum_secs = 0.0;
                out.update_skin_shine = true;
            }
        }
        out
    }
}

static ACTIVE_INJECTOR_EFFECTS: Mutex<ActiveInjectorEffects> =
    Mutex::new(ActiveInjectorEffects::new());

/// Clear all active Bio-Injector effect timers (call on disconnect or full scene reload).
pub fn clear_local_injector_effects() {
    ACTIVE_INJECTOR_EFFECTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

unsafe fn invoke_trait_modify(trait_ptr: *mut Il2CppObject, mut amount: f32, mut limit: f32) {
    unsafe {
        if trait_ptr.is_null() {
            return;
        }
        let _ = METHOD_TRAIT_MODIFY
            .invoke_managed_instance(trait_ptr, &mut il2cpp_args![&mut amount, &mut limit]);
    }
}

unsafe fn invoke_trait_set_value(trait_ptr: *mut Il2CppObject, mut value: f32) {
    unsafe {
        if trait_ptr.is_null() {
            return;
        }
        let _ = METHOD_TRAIT_SET_VALUE
            .invoke_managed_instance(trait_ptr, &mut il2cpp_args![&mut value]);
    }
}

/// Apply an incoming Bio-Injector mode onto `local_char` (`#447`):
/// - `Sedative`: arms 18s stamina + focus drain ramp (naturally triggering knockout at `focus <= 0`).
/// - `Stimulant`: immediately clears any active Sedative, wakes from unconscious (`focus >= 0.80`),
///   and restores `stamina = 1.0`, `comfort = 1.0`.
/// - `Aphrodisiac`: arms 90s gradual stimulation + sweat/skin-shine ramp.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn apply_local_injector_effect(
    local_char: *mut Il2CppObject,
    mode: InjectorMode,
) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return false;
        }
        {
            let mut st = ACTIVE_INJECTOR_EFFECTS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.trigger(mode);
        }

        if mode == InjectorMode::Stimulant {
            let model: *mut Il2CppObject =
                read_field(local_char, offsets::proto::character::instance::MODEL);
            if is_unity_object_alive(model) {
                let focus: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_FOCUS);
                if !focus.is_null() {
                    let cur: f32 = read_field(focus, OFFSET_TRAIT_VALUE);
                    let target = if cur.is_finite() { cur.max(0.80) } else { 0.80 };
                    invoke_trait_set_value(focus, target);
                }
                let stamina: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_STAMINA);
                invoke_trait_set_value(stamina, 1.0);
                let comfort: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_COMFORT);
                invoke_trait_set_value(comfort, 1.0);
            }
        }

        log_info_host(
            "mp-avatar",
            format!(
                "applied Bio-Injector mode={mode:?} on localChar=0x{:X}",
                local_char as usize
            ),
        );
        true
    }
}

/// Tick any active Sedative / Aphrodisiac Bio-Injector ramps on `local_char` once per Unity frame.
///
/// # Safety
/// Unity main thread only.
pub unsafe fn tick_local_injector_effects(local_char: *mut Il2CppObject, dt_secs: f32) -> bool {
    unsafe {
        let out = {
            let mut st = ACTIVE_INJECTOR_EFFECTS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !st.is_active() {
                return false;
            }
            st.step(dt_secs)
        };
        if !is_unity_object_alive(local_char) {
            return false;
        }
        let model: *mut Il2CppObject =
            read_field(local_char, offsets::proto::character::instance::MODEL);
        if !is_unity_object_alive(model) {
            return false;
        }

        if out.stamina_delta != 0.0 {
            let stamina: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_STAMINA);
            invoke_trait_modify(stamina, out.stamina_delta, 0.0);
        }
        if out.focus_delta != 0.0 {
            let focus: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_FOCUS);
            invoke_trait_modify(focus, out.focus_delta, SEDATIVE_FOCUS_LIMIT);
        }
        if out.stimulate_amount > 0.0 {
            let mut amt = out.stimulate_amount;
            let mut max_p = APHRODISIAC_MAX_PLEASURE;
            let _ = METHOD_MODEL_STIMULATE.call2(model, &mut amt, &mut max_p);
        }
        if out.sweat_delta != 0.0 {
            let sweat: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_SWEAT);
            invoke_trait_modify(sweat, out.sweat_delta, APHRODISIAC_SWEAT_LIMIT);
        }
        if out.update_skin_shine {
            let _ = METHOD_CHAR_UPDATE_SKIN_SHINE_DEV.call0(local_char);
        }
        true
    }
}

/// Pure tick output emitted by [`ActiveLocalShockTimer::step`] (`#581`/`#583`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShockTickOutput {
    pub damage_ticks: u32,
    pub finished: bool,
}

/// Pure timer driving `ItemZapper::Damage` over time and guaranteed `ItemZapper::StopZap` when
/// Unity skips `StartCoroutine(DamageOverTime)` on deactivated worn `Item` GOs (`#581`/`#583`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveLocalShockTimer {
    pub power: f32,
    pub remaining_secs: f32,
    pub period_secs: f32,
    pub period_accum_secs: f32,
}

impl ActiveLocalShockTimer {
    pub fn new(power: f32, duration_secs: f32, raw_period_secs: f32) -> Self {
        let p = if power.is_finite() {
            power.clamp(0.1, 1.0)
        } else {
            0.5
        };
        let dur = if duration_secs.is_finite() {
            duration_secs.clamp(0.2, 4.0)
        } else {
            0.8
        };
        let period = if raw_period_secs.is_finite() && raw_period_secs > 0.0 {
            raw_period_secs.clamp(0.05, 0.5)
        } else {
            0.25
        };
        Self {
            power: p,
            remaining_secs: dur,
            period_secs: period,
            period_accum_secs: 0.0,
        }
    }

    pub fn step(&mut self, dt_secs: f32) -> ShockTickOutput {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return ShockTickOutput {
                damage_ticks: 0,
                finished: self.remaining_secs <= 0.0,
            };
        }
        let dt = dt_secs.clamp(0.0, 0.25);
        self.remaining_secs = (self.remaining_secs - dt).max(0.0);
        self.period_accum_secs += dt;
        let mut damage_ticks = 0u32;
        while self.period_accum_secs >= self.period_secs && damage_ticks < 4 {
            self.period_accum_secs -= self.period_secs;
            damage_ticks += 1;
        }
        ShockTickOutput {
            damage_ticks,
            finished: self.remaining_secs <= 0.0,
        }
    }
}

struct ActiveLocalShockEntry {
    zapper_ptr: usize,
    zapper: GcHandle<Il2CppObject>,
    timer: ActiveLocalShockTimer,
}

// Safety: Unity handles are touched exclusively on the Unity main thread.
unsafe impl Send for ActiveLocalShockEntry {}

static ACTIVE_LOCAL_SHOCKS: OnceLock<Mutex<Vec<ActiveLocalShockEntry>>> = OnceLock::new();

fn active_local_shocks() -> &'static Mutex<Vec<ActiveLocalShockEntry>> {
    ACTIVE_LOCAL_SHOCKS.get_or_init(|| Mutex::new(Vec::new()))
}

pub(crate) fn remove_active_local_shock_ptr(zapper_ptr: usize) {
    active_local_shocks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|e| e.zapper_ptr != zapper_ptr);
}

pub(crate) unsafe fn register_active_local_shock(
    zapper: *mut Il2CppObject,
    timer: ActiveLocalShockTimer,
) {
    unsafe {
        if let Ok(handle) = GcHandle::new(zapper, false) {
            let mut list = active_local_shocks()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            list.retain(|e| e.zapper_ptr != zapper as usize);
            list.push(ActiveLocalShockEntry {
                zapper_ptr: zapper as usize,
                zapper: handle,
                timer,
            });
        }
    }
}

pub(crate) unsafe fn invoke_zapper_damage_tick(
    local_char: *mut Il2CppObject,
    zapper: *mut Il2CppObject,
    power: f32,
    period_secs: f32,
) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) || !is_unity_object_alive(zapper) {
            return false;
        }
        let long_ptr: *mut Il2CppObject = read_field(zapper, OFFSET_ITEM_ZAPPER_LONG_EFFECTS);
        if long_ptr.is_null() {
            return false;
        }
        let mut p = power;
        let mut get_args: [*mut c_void; 2] = [
            long_ptr as *mut c_void,
            (&mut p as *mut f32).cast::<c_void>(),
        ];
        let Ok(effect_ptr) = METHOD_ITEM_ZAPPER_GET_EFFECT.invoke_instance(zapper, &mut get_args)
        else {
            return false;
        };
        if effect_ptr.is_null() {
            return false;
        }
        let mut p_arg = power;
        let mut per_period = power * period_secs;
        let mut dmg_args: [*mut c_void; 4] = [
            local_char as *mut c_void,
            effect_ptr as *mut c_void,
            (&mut p_arg as *mut f32).cast::<c_void>(),
            (&mut per_period as *mut f32).cast::<c_void>(),
        ];
        METHOD_ITEM_ZAPPER_DAMAGE
            .invoke_instance(zapper, &mut dmg_args)
            .is_ok()
    }
}

/// Advance any active Rust-driven `DamageOverTime` local shock timers (`!zapper.isActiveAndEnabled`)
/// and invoke `ItemZapper::StopZap()` as soon as duration expires so `isZapping` never sticks (`#581`).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn tick_local_shock_effects(local_char: *mut Il2CppObject, dt_secs: f32) -> bool {
    unsafe {
        let mut ticks_to_apply: Vec<(*mut Il2CppObject, f32, f32, u32)> = Vec::new();
        let mut finished_zappers: Vec<ActiveLocalShockEntry> = Vec::new();
        {
            let mut list = active_local_shocks()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if list.is_empty() {
                return false;
            }
            let mut idx = 0;
            while idx < list.len() {
                let zapper = list[idx].zapper.target();
                if !is_unity_object_alive(zapper) || !is_unity_object_alive(local_char) {
                    finished_zappers.push(list.remove(idx));
                    continue;
                }
                let out = list[idx].timer.step(dt_secs);
                if out.damage_ticks > 0 {
                    ticks_to_apply.push((
                        zapper,
                        list[idx].timer.power,
                        list[idx].timer.period_secs,
                        out.damage_ticks,
                    ));
                }
                if out.finished {
                    finished_zappers.push(list.remove(idx));
                } else {
                    idx += 1;
                }
            }
        }
        for (zapper, power, period_secs, count) in ticks_to_apply {
            for _ in 0..count {
                let _ = invoke_zapper_damage_tick(local_char, zapper, power, period_secs);
            }
        }
        for entry in finished_zappers {
            let zapper = entry.zapper.target();
            if is_unity_object_alive(zapper) {
                let _ = force_stop_item_zapper(zapper);
            }
        }
        true
    }
}

/// Stop and clear all active Rust-driven local shock timers (disconnect / full scene reload).
///
/// # Safety
/// Unity main thread only.
pub unsafe fn clear_local_shock_effects() {
    unsafe {
        let removed: Vec<ActiveLocalShockEntry> = {
            let mut list = active_local_shocks()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            core::mem::take(&mut *list)
        };
        if fots_modloader_il2cpp::Il2CppApi::get().is_some() {
            for entry in removed {
                let zapper = entry.zapper.target();
                if is_unity_object_alive(zapper) {
                    let _ = force_stop_item_zapper(zapper);
                }
            }
        }
    }
}

/// Returns `true` if `name` identifies a passive shockable electro-wearable (such as
/// `electro_nipple_clamps` / `ElectroNippleClamps1(Clone)`) that has no native `ItemZapper`
/// component in vanilla and therefore uses [`apply_egg_shock_on_local_char`] (`#600`).
pub fn is_shockable_electro_item_name(name: &str) -> bool {
    let clean = crate::avatar::skin::strip_clone_suffix(name)
        .trim()
        .to_ascii_lowercase();
    if clean.is_empty() {
        return false;
    }
    let compact: String = clean
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    compact.contains("electronippleclamp") || compact.contains("electrotongueclamp")
}

/// Pure proportional shock parameters when zapping a worn `ItemEgg` or `electro_nipple_clamps` (`#598`/`#600`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EggShockDeltas {
    pub clamped_power: f32,
    pub clamped_duration: f32,
    pub face_expression: &'static str,
    pub comfort_delta: f32,
    pub stamina_delta: f32,
    pub focus_delta: f32,
    pub health_delta: f32,
    pub health_min_limit: f32,
}

/// Compute proportional trait deltas & facial expression for an `ItemEgg` shock (`#598`).
pub fn compute_egg_shock_deltas(power: f32, duration: f32) -> EggShockDeltas {
    let p = if power.is_finite() {
        power.clamp(0.1, 1.0)
    } else {
        0.5
    };
    let dur = if duration.is_finite() && duration > 0.0 {
        duration.clamp(0.35, 3.0)
    } else {
        0.6
    };
    EggShockDeltas {
        clamped_power: p,
        clamped_duration: dur,
        face_expression: if p >= 0.6 { "scream" } else { "pain" },
        comfort_delta: -0.12 * p,
        stamina_delta: -0.10 * p,
        focus_delta: -0.10 * p,
        health_delta: -0.03 * p,
        health_min_limit: 0.15,
    }
}

/// Locate any loaded `Proto.ItemZapper` instance in `Resources` so `ItemEgg` shocks can borrow
/// the game's real electric zap `AudioClip` (`#598`).
pub(crate) unsafe fn find_any_loaded_zapper_for_sfx() -> Option<*mut Il2CppObject> {
    unsafe {
        let all = Resources::find_objects_of_type_all(TYPE_ITEM_ZAPPER).ok()?;
        all.into_iter().find(|&z| is_unity_object_alive(z))
    }
}

unsafe fn invoke_start_body_expr(
    character: *mut Il2CppObject,
    expr_type: u8,
    name: &str,
    mut exec_dur: f32,
    mut fade_out: f32,
) {
    unsafe {
        let Ok(name_il) = create_il2cpp_string(name) else {
            return;
        };
        let mut ty: i32 = i32::from(expr_type);
        let mut priority: i32 = 10;
        let mut weight: f32 = 1.0;
        let mut fade_in: f32 = 0.05;
        let mut unscaled: u8 = 0;
        let mut args: [*mut c_void; 8] = [
            (&mut ty as *mut i32).cast::<c_void>(),
            name_il as *mut c_void,
            (&mut priority as *mut i32).cast::<c_void>(),
            (&mut weight as *mut f32).cast::<c_void>(),
            (&mut fade_in as *mut f32).cast::<c_void>(),
            (&mut exec_dur as *mut f32).cast::<c_void>(),
            (&mut fade_out as *mut f32).cast::<c_void>(),
            (&mut unscaled as *mut u8).cast::<c_void>(),
        ];
        let _ = METHOD_CHAR_START_BODY_EXPRESSION_DEV.invoke_instance(character, &mut args);
    }
}

unsafe fn invoke_stop_body_expr(character: *mut Il2CppObject, expr_type: u8, mut duration: f32) {
    unsafe {
        let mut ty: i32 = i32::from(expr_type);
        let mut args: [*mut c_void; 2] = [
            (&mut ty as *mut i32).cast::<c_void>(),
            (&mut duration as *mut f32).cast::<c_void>(),
        ];
        let _ = METHOD_CHAR_STOP_BODY_EXPRESSION_DEV.invoke_instance(character, &mut args);
    }
}

/// Apply a [`ShockCommand`] on `local_char` via a worn `ItemEgg` (`#598`): triggers `"zapped"` +
/// `"scream"`/`"pain"` body expressions, proportional trait deltas (health floored at `0.15`),
/// electric zap + pain SFX, and electric-cyan floating `"zap!"`/`"ZAP!!"` world text.
///
/// # Safety
/// Unity main thread only.
pub(crate) unsafe fn apply_egg_shock_on_local_char(
    local_char: *mut Il2CppObject,
    cmd: ShockCommand,
) -> bool {
    unsafe {
        if !is_unity_object_alive(local_char) {
            return false;
        }
        match cmd {
            ShockCommand::Zap { power, duration } => {
                let d = compute_egg_shock_deltas(power, duration);
                invoke_start_body_expr(
                    local_char,
                    TYPE_BODY_FULL,
                    "zapped",
                    d.clamped_duration,
                    0.20,
                );
                invoke_start_body_expr(
                    local_char,
                    TYPE_FACIAL_FULL,
                    d.face_expression,
                    d.clamped_duration,
                    0.25,
                );

                let model: *mut Il2CppObject =
                    read_field(local_char, offsets::proto::character::instance::MODEL);
                if is_unity_object_alive(model) {
                    let comfort: *mut Il2CppObject =
                        read_field(model, OFFSET_CHARACTER_MODEL_COMFORT);
                    invoke_trait_modify(comfort, d.comfort_delta, 0.0);
                    let stamina: *mut Il2CppObject =
                        read_field(model, OFFSET_CHARACTER_MODEL_STAMINA);
                    invoke_trait_modify(stamina, d.stamina_delta, 0.0);
                    let focus: *mut Il2CppObject = read_field(model, OFFSET_CHARACTER_MODEL_FOCUS);
                    invoke_trait_modify(focus, d.focus_delta, 0.0);
                    let health: *mut Il2CppObject =
                        read_field(model, OFFSET_CHARACTER_MODEL_HEALTH);
                    invoke_trait_modify(health, d.health_delta, d.health_min_limit);
                }

                let played_zap = find_any_loaded_zapper_for_sfx().is_some_and(|z| {
                    play_zapper_sfx_on_character(
                        local_char,
                        core::ptr::null_mut(),
                        z,
                        d.clamped_power,
                    )
                });
                if !played_zap && let Ok(elec_il) = create_il2cpp_string("electric") {
                    let mut part: i32 = 0;
                    let mut intensity = d.clamped_power;
                    let mut args: [*mut c_void; 3] = [
                        elec_il as *mut c_void,
                        (&mut part as *mut i32).cast::<c_void>(),
                        (&mut intensity as *mut f32).cast::<c_void>(),
                    ];
                    let _ =
                        METHOD_CHAR_PLAY_DAMAGE_SOUND_DEV.invoke_instance(local_char, &mut args);
                }
                if let Ok(pain_il) = create_il2cpp_string("pain") {
                    let mut part: i32 = 0;
                    let mut intensity = d.clamped_power;
                    let mut delay: f32 = 0.0;
                    let mut interrupt: u8 = 0;
                    let mut args: [*mut c_void; 5] = [
                        pain_il as *mut c_void,
                        (&mut part as *mut i32).cast::<c_void>(),
                        (&mut intensity as *mut f32).cast::<c_void>(),
                        (&mut delay as *mut f32).cast::<c_void>(),
                        (&mut interrupt as *mut u8).cast::<c_void>(),
                    ];
                    let _ =
                        METHOD_CHAR_PLAY_DAMAGE_COMMENT_DEV.invoke_instance(local_char, &mut args);
                }

                let _ = crate::avatar::buzz_fx::spawn_zap_fx_for_character(
                    local_char,
                    true,
                    d.clamped_power,
                );
                log_info_host(
                    "mp-avatar",
                    format!(
                        "applied ItemEgg shock ShockCommand::{cmd:?} on localChar=0x{:X}",
                        local_char as usize
                    ),
                );
                true
            }
            ShockCommand::Stop => {
                invoke_stop_body_expr(local_char, TYPE_BODY_FULL, 0.15);
                invoke_stop_body_expr(local_char, TYPE_FACIAL_FULL, 0.15);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shockable_electro_item_name_matches_nipple_clamps_variants_and_rejects_others() {
        assert!(is_shockable_electro_item_name("electro_nipple_clamps"));
        assert!(is_shockable_electro_item_name("ElectroNippleClamps1"));
        assert!(is_shockable_electro_item_name(
            "ElectroNippleClamps1(Clone)"
        ));
        assert!(is_shockable_electro_item_name("electro nipple clamps"));
        assert!(!is_shockable_electro_item_name("chaincollar"));
        assert!(!is_shockable_electro_item_name("armbinder"));
        assert!(!is_shockable_electro_item_name(""));
    }
}
