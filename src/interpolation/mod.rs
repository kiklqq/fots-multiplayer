//! Remote peer transform interpolation buffer (velocity-assisted Hermite lerp,
//! shortest-path quaternion slerp, bounded extrapolation, teleport hard-snap, replicated
//! animator state) and BONELAB Fusion-style PD physics controller helpers.

#[cfg(test)]
mod tests;

use crate::protocol::{NetQuat, NetVec3};
use std::collections::VecDeque;

/// Default render delay (~100 ms) to absorb jitter at 25 Hz (40 ms snapshot interval).
pub const DEFAULT_RENDER_DELAY_SECS: f64 = 0.100;

/// Maximum forward extrapolation duration when packets stall (150 ms clamp).
pub const MAX_EXTRAPOLATION_SECS: f64 = 0.150;

/// Maximum snapshots retained per remote peer.
const MAX_BUFFER_LEN: usize = 64;

/// Timestamped remote transform and animator sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformSnapshot {
    pub remote_time_secs: f64,
    pub pos: NetVec3,
    pub rot: NetQuat,
    pub vel: NetVec3,
    pub look_dir: NetVec3,
    pub stance: u8,
    pub anim_input: NetVec3,
    pub anim_horiz_mag: f32,
    pub is_grounded: bool,
    pub control_mode: u8,
    pub arms_alternate: f32,
    pub arms_horizontal: f32,
    pub arms_vertical: f32,
    pub guard_height: f32,
    pub override_arms_weight: f32,
}

/// Output pose evaluated at the current render time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InterpolatedPose {
    pub pos: NetVec3,
    pub rot: NetQuat,
    pub vel: NetVec3,
    pub look_dir: NetVec3,
    pub stance: u8,
    pub anim_input: NetVec3,
    pub anim_horiz_mag: f32,
    pub is_grounded: bool,
    pub control_mode: u8,
    pub arms_alternate: f32,
    pub arms_horizontal: f32,
    pub arms_vertical: f32,
    pub guard_height: f32,
    pub override_arms_weight: f32,
    /// Non-zero when the buffer ran past its newest sample and extrapolated forward.
    pub extrapolated_secs: f64,
    /// Elapsed wall/simulation time since the most recent transform packet arrived.
    pub secs_since_last_packet: f64,
}

/// Tuning gains and acceleration clamps for physics-driven PD body/ragdoll tracking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdParams {
    pub kp_pos: f32,
    pub kd_pos: f32,
    pub kp_rot: f32,
    pub kd_rot: f32,
    pub max_linear_accel: f32,
    pub max_angular_accel: f32,
}

impl Default for PdParams {
    fn default() -> Self {
        Self {
            kp_pos: 120.0,
            kd_pos: 18.0,
            kp_rot: 80.0,
            kd_rot: 12.0,
            max_linear_accel: 250.0,
            max_angular_accel: 200.0,
        }
    }
}

/// Compute clamped PD linear acceleration `[ax, ay, az]` driving a rigidbody toward `(target_pos, target_vel)`.
pub fn pd_linear_accel(
    pos: [f32; 3],
    target_pos: [f32; 3],
    vel: [f32; 3],
    target_vel: [f32; 3],
    params: &PdParams,
) -> [f32; 3] {
    let raw = [
        params.kp_pos * (target_pos[0] - pos[0]) + params.kd_pos * (target_vel[0] - vel[0]),
        params.kp_pos * (target_pos[1] - pos[1]) + params.kd_pos * (target_vel[1] - vel[1]),
        params.kp_pos * (target_pos[2] - pos[2]) + params.kd_pos * (target_vel[2] - vel[2]),
    ];
    clamp_vec3_mag(raw, params.max_linear_accel.max(0.0))
}

/// Compute clamped PD angular acceleration `[wx, wy, wz]` driving a rigidbody orientation `rot` (`[x,y,z,w]`)
/// toward `target_rot` (`[x,y,z,w]`) along the shortest quaternion arc.
pub fn pd_angular_accel(
    rot: [f32; 4],
    target_rot: [f32; 4],
    ang_vel: [f32; 3],
    params: &PdParams,
) -> [f32; 3] {
    let cur = NetQuat::from_array(rot).normalized();
    let tgt = NetQuat::from_array(target_rot).normalized();

    let inv_cur = NetQuat::new(-cur.x, -cur.y, -cur.z, cur.w);
    let mut q_err = quat_mul(tgt, inv_cur).normalized();

    if q_err.w < 0.0 {
        q_err = NetQuat::new(-q_err.x, -q_err.y, -q_err.z, -q_err.w);
    }

    let sin_half = (q_err.x * q_err.x + q_err.y * q_err.y + q_err.z * q_err.z).sqrt();
    let rot_err = if sin_half > 1e-6 {
        let angle = 2.0 * sin_half.atan2(q_err.w.clamp(0.0, 1.0));
        let scale = angle / sin_half;
        [q_err.x * scale, q_err.y * scale, q_err.z * scale]
    } else {
        [2.0 * q_err.x, 2.0 * q_err.y, 2.0 * q_err.z]
    };

    let raw = [
        params.kp_rot * rot_err[0] - params.kd_rot * ang_vel[0],
        params.kp_rot * rot_err[1] - params.kd_rot * ang_vel[1],
        params.kp_rot * rot_err[2] - params.kd_rot * ang_vel[2],
    ];
    clamp_vec3_mag(raw, params.max_angular_accel.max(0.0))
}

/// BONELAB Fusion hard-teleport divergence check: `dist_sqr > 2.0 * (vel_mag + 1.0)`.
#[inline]
pub fn should_hard_teleport(pos: [f32; 3], target_pos: [f32; 3], vel: [f32; 3]) -> bool {
    let dx = target_pos[0] - pos[0];
    let dy = target_pos[1] - pos[1];
    let dz = target_pos[2] - pos[2];
    let dist_sqr = dx * dx + dy * dy + dz * dz;
    let vel_mag = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
    dist_sqr > 2.0 * (vel_mag + 1.0)
}

#[inline]
fn clamp_vec3_mag(v: [f32; 3], max_mag: f32) -> [f32; 3] {
    let mag_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if mag_sq > max_mag * max_mag && mag_sq > 1e-12 {
        let scale = max_mag / mag_sq.sqrt();
        [v[0] * scale, v[1] * scale, v[2] * scale]
    } else {
        v
    }
}

#[inline]
fn quat_mul(a: NetQuat, b: NetQuat) -> NetQuat {
    NetQuat::new(
        a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
        a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
        a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
    )
}

/// Per-peer snapshot ring buffer producing smooth poses at `now - render_delay`.
#[derive(Debug, Clone)]
pub struct InterpolationBuffer {
    render_delay_secs: f64,
    max_extrapolation_secs: f64,
    snapshots: VecDeque<TransformSnapshot>,
    last_teleport_seq: Option<u32>,
    hard_snap: Option<TransformSnapshot>,
}

impl Default for InterpolationBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_RENDER_DELAY_SECS, MAX_EXTRAPOLATION_SECS)
    }
}

impl InterpolationBuffer {
    /// Construct a new interpolation buffer with custom render delay and extrapolation clamp.
    pub fn new(render_delay_secs: f64, max_extrapolation_secs: f64) -> Self {
        Self {
            render_delay_secs: render_delay_secs.max(0.0),
            max_extrapolation_secs: max_extrapolation_secs.clamp(0.0, MAX_EXTRAPOLATION_SECS),
            snapshots: VecDeque::with_capacity(MAX_BUFFER_LEN),
            last_teleport_seq: None,
            hard_snap: None,
        }
    }

    /// Number of buffered snapshots currently retained.
    #[inline]
    pub fn len(&self) -> usize {
        self.snapshots.len()
    }

    /// Returns `true` if no snapshots have been pushed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty() && self.hard_snap.is_none()
    }

    /// Clear all buffered history (e.g. on scene load).
    pub fn clear(&mut self) {
        self.snapshots.clear();
        self.hard_snap = None;
    }

    /// Insert a new transform snapshot, dropping out-of-order samples older than the latest.
    pub fn push(&mut self, mut snap: TransformSnapshot) {
        snap.rot = snap.rot.normalized();
        snap.look_dir = snap.look_dir.normalized();

        if let Some(last) = self.snapshots.back() {
            if snap.remote_time_secs <= last.remote_time_secs {
                return;
            }
        }
        if let Some(snap_override) = self.hard_snap {
            if snap.remote_time_secs > snap_override.remote_time_secs {
                self.hard_snap = None;
            } else {
                return;
            }
        }
        if self.snapshots.len() >= MAX_BUFFER_LEN {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back(snap);
    }

    /// Apply a sequence-stamped hard teleport override, flushing pre-teleport interpolation history.
    ///
    /// Returns `true` if the override was accepted (strictly newer `seq`), `false` if stale.
    pub fn apply_teleport_override(
        &mut self,
        seq: u32,
        time_secs: f64,
        pos: NetVec3,
        rot: NetQuat,
    ) -> bool {
        if let Some(prev) = self.last_teleport_seq {
            if seq <= prev {
                return false;
            }
        }
        self.last_teleport_seq = Some(seq);
        self.snapshots.clear();
        let snap = TransformSnapshot {
            remote_time_secs: time_secs,
            pos,
            rot: rot.normalized(),
            vel: NetVec3::ZERO,
            look_dir: NetVec3::new(0.0, 0.0, 1.0),
            stance: 0,
            anim_input: NetVec3::ZERO,
            anim_horiz_mag: 0.0,
            is_grounded: true,
            control_mode: 0,
            arms_alternate: 0.0,
            arms_horizontal: 0.0,
            arms_vertical: 0.0,
            guard_height: 0.0,
            override_arms_weight: 0.0,
        };
        self.snapshots.push_back(snap);
        self.hard_snap = Some(snap);
        true
    }

    /// Evaluate the interpolated (or boundedly extrapolated) pose at `current_time_secs`.
    pub fn sample(&self, current_time_secs: f64) -> Option<InterpolatedPose> {
        if let Some(snap) = self.hard_snap {
            let since = (current_time_secs - snap.remote_time_secs).max(0.0);
            return Some(InterpolatedPose {
                pos: snap.pos,
                rot: snap.rot.normalized(),
                vel: NetVec3::ZERO,
                look_dir: snap.look_dir,
                stance: snap.stance,
                anim_input: NetVec3::ZERO,
                anim_horiz_mag: 0.0,
                is_grounded: true,
                control_mode: snap.control_mode,
                arms_alternate: snap.arms_alternate,
                arms_horizontal: snap.arms_horizontal,
                arms_vertical: snap.arms_vertical,
                guard_height: snap.guard_height,
                override_arms_weight: snap.override_arms_weight,
                extrapolated_secs: 0.0,
                secs_since_last_packet: since,
            });
        }
        if self.snapshots.is_empty() {
            return None;
        }

        let last = self.snapshots.back().copied()?;
        let secs_since_last_packet = (current_time_secs - last.remote_time_secs).max(0.0);
        let render_time = current_time_secs - self.render_delay_secs;
        let first = self.snapshots.front().copied()?;
        if render_time <= first.remote_time_secs {
            return Some(InterpolatedPose {
                pos: first.pos,
                rot: first.rot.normalized(),
                vel: first.vel,
                look_dir: first.look_dir,
                stance: first.stance,
                anim_input: first.anim_input,
                anim_horiz_mag: first.anim_horiz_mag,
                is_grounded: first.is_grounded,
                control_mode: first.control_mode,
                arms_alternate: first.arms_alternate,
                arms_horizontal: first.arms_horizontal,
                arms_vertical: first.arms_vertical,
                guard_height: first.guard_height,
                override_arms_weight: first.override_arms_weight,
                extrapolated_secs: 0.0,
                secs_since_last_packet,
            });
        }

        if render_time >= last.remote_time_secs {
            let extrap = (render_time - last.remote_time_secs).min(self.max_extrapolation_secs);
            let extrap_f32 = extrap as f32;
            let pos = NetVec3::new(
                last.pos.x + last.vel.x * extrap_f32,
                last.pos.y + last.vel.y * extrap_f32,
                last.pos.z + last.vel.z * extrap_f32,
            );
            return Some(InterpolatedPose {
                pos,
                rot: last.rot.normalized(),
                vel: last.vel,
                look_dir: last.look_dir,
                stance: last.stance,
                anim_input: last.anim_input,
                anim_horiz_mag: last.anim_horiz_mag,
                is_grounded: last.is_grounded,
                control_mode: last.control_mode,
                arms_alternate: last.arms_alternate,
                arms_horizontal: last.arms_horizontal,
                arms_vertical: last.arms_vertical,
                guard_height: last.guard_height,
                override_arms_weight: last.override_arms_weight,
                extrapolated_secs: extrap,
                secs_since_last_packet,
            });
        }

        for idx in 0..self.snapshots.len().saturating_sub(1) {
            let a = self.snapshots[idx];
            let b = self.snapshots[idx + 1];
            if render_time >= a.remote_time_secs && render_time <= b.remote_time_secs {
                let dt = b.remote_time_secs - a.remote_time_secs;
                let t = if dt > 1e-6 {
                    ((render_time - a.remote_time_secs) / dt).clamp(0.0, 1.0) as f32
                } else {
                    1.0
                };
                let pos = hermite_or_lerp_vec3(a.pos, a.vel, b.pos, b.vel, dt as f32, t);
                let rot = slerp_quat(a.rot, b.rot, t);
                let vel = lerp_vec3(a.vel, b.vel, t);
                let look_dir = lerp_vec3(a.look_dir, b.look_dir, t).normalized();
                let stance = if t >= 0.5 { b.stance } else { a.stance };
                let anim_input = lerp_vec3(a.anim_input, b.anim_input, t);
                let anim_horiz_mag = a.anim_horiz_mag + (b.anim_horiz_mag - a.anim_horiz_mag) * t;
                let is_grounded = if t >= 0.5 {
                    b.is_grounded
                } else {
                    a.is_grounded
                };
                let control_mode = if t >= 0.5 {
                    b.control_mode
                } else {
                    a.control_mode
                };
                let arms_alternate = a.arms_alternate + (b.arms_alternate - a.arms_alternate) * t;
                let arms_horizontal =
                    a.arms_horizontal + (b.arms_horizontal - a.arms_horizontal) * t;
                let arms_vertical = a.arms_vertical + (b.arms_vertical - a.arms_vertical) * t;
                let guard_height = a.guard_height + (b.guard_height - a.guard_height) * t;
                let override_arms_weight =
                    a.override_arms_weight + (b.override_arms_weight - a.override_arms_weight) * t;
                return Some(InterpolatedPose {
                    pos,
                    rot,
                    vel,
                    look_dir,
                    stance,
                    anim_input,
                    anim_horiz_mag,
                    is_grounded,
                    control_mode,
                    arms_alternate,
                    arms_horizontal,
                    arms_vertical,
                    guard_height,
                    override_arms_weight,
                    extrapolated_secs: 0.0,
                    secs_since_last_packet,
                });
            }
        }

        Some(InterpolatedPose {
            pos: last.pos,
            rot: last.rot.normalized(),
            vel: last.vel,
            look_dir: last.look_dir,
            stance: last.stance,
            anim_input: last.anim_input,
            anim_horiz_mag: last.anim_horiz_mag,
            is_grounded: last.is_grounded,
            control_mode: last.control_mode,
            arms_alternate: last.arms_alternate,
            arms_horizontal: last.arms_horizontal,
            arms_vertical: last.arms_vertical,
            guard_height: last.guard_height,
            override_arms_weight: last.override_arms_weight,
            extrapolated_secs: 0.0,
            secs_since_last_packet,
        })
    }
}

/// Linear interpolation between two 3D vectors.
#[inline]
pub fn lerp_vec3(a: NetVec3, b: NetVec3, t: f32) -> NetVec3 {
    NetVec3::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
    )
}

/// Cubic Hermite interpolation when velocities are non-zero; collapses cleanly to exact linear
/// interpolation when velocities are zero or match constant linear velocity.
#[inline]
pub fn hermite_or_lerp_vec3(
    p0: NetVec3,
    v0: NetVec3,
    p1: NetVec3,
    v1: NetVec3,
    dt: f32,
    t: f32,
) -> NetVec3 {
    if v0.length_sq() < 1e-8 && v1.length_sq() < 1e-8 {
        return lerp_vec3(p0, p1, t);
    }
    let t2 = t * t;
    let t3 = t2 * t;
    let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
    let h10 = t3 - 2.0 * t2 + t;
    let h01 = -2.0 * t3 + 3.0 * t2;
    let h11 = t3 - t2;

    NetVec3::new(
        h00 * p0.x + h10 * dt * v0.x + h01 * p1.x + h11 * dt * v1.x,
        h00 * p0.y + h10 * dt * v0.y + h01 * p1.y + h11 * dt * v1.y,
        h00 * p0.z + h10 * dt * v0.z + h01 * p1.z + h11 * dt * v1.z,
    )
}

/// Shortest-path spherical linear interpolation between two quaternions, always normalized.
pub fn slerp_quat(a: NetQuat, b: NetQuat, t: f32) -> NetQuat {
    let a = a.normalized();
    let mut b = b.normalized();
    let mut dot = a.dot(b);

    if dot < 0.0 {
        b = NetQuat::new(-b.x, -b.y, -b.z, -b.w);
        dot = -dot;
    }

    if dot > 0.9995 {
        return NetQuat::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.z + (b.z - a.z) * t,
            a.w + (b.w - a.w) * t,
        )
        .normalized();
    }

    let theta_0 = dot.clamp(-1.0, 1.0).acos();
    let theta = theta_0 * t;
    let sin_theta = theta.sin();
    let sin_theta_0 = theta_0.sin();

    let s0 = theta.cos() - dot * sin_theta / sin_theta_0;
    let s1 = sin_theta / sin_theta_0;

    NetQuat::new(
        s0 * a.x + s1 * b.x,
        s0 * a.y + s1 * b.y,
        s0 * a.z + s1 * b.z,
        s0 * a.w + s1 * b.w,
    )
    .normalized()
}
