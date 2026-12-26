use super::*;
use core::f32::consts::FRAC_PI_2;

fn approx(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn snap(time: f64, pos: NetVec3, vel: NetVec3) -> TransformSnapshot {
    TransformSnapshot {
        remote_time_secs: time,
        pos,
        rot: NetQuat::IDENTITY,
        vel,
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
    }
}

#[test]
fn midpoint_lerp_evaluates_exact_center() {
    let mut buf = InterpolationBuffer::new(0.100, 0.150);
    let mut s0 = snap(1.0, NetVec3::new(0.0, 0.0, 0.0), NetVec3::ZERO);
    s0.anim_input = NetVec3::new(0.0, 0.0, 0.2);
    s0.anim_horiz_mag = 0.2;
    let mut s1 = snap(1.1, NetVec3::new(10.0, 4.0, -6.0), NetVec3::ZERO);
    s1.stance = 1;
    s1.anim_input = NetVec3::new(0.0, 0.0, 1.0);
    s1.anim_horiz_mag = 1.0;
    s1.is_grounded = false;
    s1.control_mode = 1;
    buf.push(s0);
    buf.push(s1);

    let pose = buf.sample(1.15).expect("expected interpolated pose");
    assert!(approx(pose.pos.x, 5.0, 1e-4));
    assert!(approx(pose.pos.y, 2.0, 1e-4));
    assert!(approx(pose.pos.z, -3.0, 1e-4));
    assert!(approx(pose.anim_input.z, 0.6, 1e-4));
    assert!(approx(pose.anim_horiz_mag, 0.6, 1e-4));
    assert!(!pose.is_grounded);
    assert_eq!(pose.control_mode, 1);
    assert_eq!(pose.extrapolated_secs, 0.0);
    assert!((pose.secs_since_last_packet - 0.05).abs() < 1e-6);
}

#[test]
fn quaternion_slerp_takes_shortest_path_when_dot_negative() {
    let q0 = NetQuat::IDENTITY;
    let half = FRAC_PI_2 * 0.5;
    let q1_neg = NetQuat::new(0.0, -half.sin(), 0.0, -half.cos());
    assert!(q0.dot(q1_neg) < 0.0);

    let mid = slerp_quat(q0, q1_neg, 0.5);
    let expected_half = FRAC_PI_2 * 0.25;
    assert!(approx(mid.y, expected_half.sin(), 1e-4));
    assert!(approx(mid.w, expected_half.cos(), 1e-4));
    assert!(approx(mid.dot(mid), 1.0, 1e-5));
}

#[test]
fn extrapolation_clamps_at_150ms_and_tracks_packet_age() {
    let mut buf = InterpolationBuffer::new(0.100, 0.150);
    let mut s = snap(
        2.0,
        NetVec3::new(1.0, 0.0, 0.0),
        NetVec3::new(10.0, 0.0, 0.0),
    );
    s.look_dir = NetVec3::new(1.0, 0.0, 0.0);
    buf.push(s);

    let pose = buf.sample(2.6).expect("expected extrapolated pose");
    assert!((pose.extrapolated_secs - 0.150).abs() < 1e-6);
    assert!((pose.secs_since_last_packet - 0.6).abs() < 1e-6);
    assert!(approx(pose.pos.x, 2.5, 1e-4));
}

#[test]
fn teleport_override_hard_snaps_and_rejects_stale_seq() {
    let mut buf = InterpolationBuffer::new(0.100, 0.150);
    buf.push(snap(
        5.0,
        NetVec3::new(0.0, 0.0, 0.0),
        NetVec3::new(2.0, 0.0, 0.0),
    ));

    assert!(buf.apply_teleport_override(
        3,
        5.05,
        NetVec3::new(100.0, 20.0, -50.0),
        NetQuat::IDENTITY
    ));
    assert!(!buf.apply_teleport_override(3, 5.06, NetVec3::new(0.0, 0.0, 0.0), NetQuat::IDENTITY));
    assert!(!buf.apply_teleport_override(2, 5.06, NetVec3::new(0.0, 0.0, 0.0), NetQuat::IDENTITY));

    let snapped = buf.sample(5.05).expect("expected snapped pose");
    assert!(approx(snapped.pos.x, 100.0, 1e-4));
    assert!(approx(snapped.pos.y, 20.0, 1e-4));
    assert!(approx(snapped.pos.z, -50.0, 1e-4));

    buf.push(snap(5.02, NetVec3::new(0.5, 0.0, 0.0), NetVec3::ZERO));
    assert!(approx(buf.sample(5.06).unwrap().pos.x, 100.0, 1e-4));

    buf.push(snap(5.20, NetVec3::new(102.0, 20.0, -50.0), NetVec3::ZERO));
    let resumed = buf.sample(5.225).expect("expected resumed pose");
    assert!(approx(resumed.pos.x, 101.0, 1e-3));
}

#[test]
fn pd_linear_and_angular_accel_and_hard_teleport_threshold() {
    let params = PdParams {
        kp_pos: 10.0,
        kd_pos: 2.0,
        kp_rot: 20.0,
        kd_rot: 4.0,
        max_linear_accel: 50.0,
        max_angular_accel: 40.0,
    };

    let a = pd_linear_accel(
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [0.5, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        &params,
    );
    assert!(approx(a[0], 21.0, 1e-4));
    assert!(approx(a[1], 0.0, 1e-4));
    assert!(approx(a[2], 0.0, 1e-4));

    let clamped = pd_linear_accel(
        [0.0, 0.0, 0.0],
        [100.0, 0.0, 0.0],
        [0.0; 3],
        [0.0; 3],
        &params,
    );
    assert!(approx(clamped[0], 50.0, 1e-4));

    let half = FRAC_PI_2 * 0.5;
    let q_target_neg = [0.0, -half.sin(), 0.0, -half.cos()];
    let w = pd_angular_accel([0.0, 0.0, 0.0, 1.0], q_target_neg, [0.0, 0.5, 0.0], &params);
    let expected_wy = 20.0 * FRAC_PI_2 - 2.0;
    assert!(approx(w[0], 0.0, 1e-3));
    assert!(approx(w[1], expected_wy, 1e-3));
    assert!(approx(w[2], 0.0, 1e-3));

    assert!(!should_hard_teleport(
        [0.0, 0.0, 0.0],
        [1.4, 0.0, 0.0],
        [0.0, 0.0, 0.0]
    ));
    assert!(should_hard_teleport(
        [0.0, 0.0, 0.0],
        [1.5, 0.0, 0.0],
        [0.0, 0.0, 0.0]
    ));
    assert!(!should_hard_teleport(
        [0.0, 0.0, 0.0],
        [2.8, 0.0, 0.0],
        [3.0, 0.0, 0.0]
    ));
    assert!(should_hard_teleport(
        [0.0, 0.0, 0.0],
        [2.9, 0.0, 0.0],
        [3.0, 0.0, 0.0]
    ));
}
