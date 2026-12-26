//! Outbound `GameToNet` command handler for the UDP Client (`renet2`).

use crate::protocol::{Channel, PROTOCOL_VERSION, Packet};
use crate::transport::client::ClientLoopState;
use crate::transport::{GameToNet, LocalTransformSample, client_send_pkt};
use renet2::RenetClient;

/// Handle a single `GameToNet` command on the Client loop thread.
/// Returns `true` when `GameToNet::Shutdown` was received.
pub(crate) fn handle_client_command(
    cmd: GameToNet,
    client: &mut RenetClient,
    st: &mut ClientLoopState,
) -> bool {
    match cmd {
        GameToNet::SendTransform(t) if st.local_peer_id != 0 => {
            let seq = st.next_xform_seq;
            st.next_xform_seq = st.next_xform_seq.wrapping_add(1);
            send_client_transform(client, st, seq, t);
        }
        GameToNet::SendTransformWithSeq { seq, sample } if st.local_peer_id != 0 => {
            send_client_transform(client, st, seq, sample);
        }
        GameToNet::DoorInteract {
            door_guid, action, ..
        } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::DoorRequest { door_guid, action },
                &mut st.counters,
            );
        }
        GameToNet::ElevatorInteract {
            elevator_guid,
            action,
            cabin_pos,
            ..
        } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::ElevatorRequest {
                    elevator_guid,
                    action,
                    cabin_pos,
                },
                &mut st.counters,
            );
        }
        GameToNet::UpdateAppearance(app) => {
            if !app.template_name.trim().is_empty() {
                st.preset = app.template_name.trim().to_string();
            }
            st.appearance = app.clone();
            if st.local_peer_id != 0 {
                client_send_pkt(
                    client,
                    Channel::ReliableOrdered,
                    &Packet::AppearanceUpdate {
                        peer_id: st.local_peer_id,
                        appearance: app,
                    },
                    &mut st.counters,
                );
            }
        }
        GameToNet::UpdateName(new_name) => {
            let trimmed = new_name.trim();
            if !trimmed.is_empty() {
                st.name = trimmed.to_string();
                if st.local_peer_id != 0 {
                    client_send_pkt(
                        client,
                        Channel::ReliableOrdered,
                        &Packet::Hello {
                            protocol_version: PROTOCOL_VERSION,
                            player_uid: st.player_uid.clone(),
                            name: st.name.clone(),
                            preset: st.preset.clone(),
                            appearance: st.appearance.clone(),
                            resume_epoch: None,
                            previous_peer_id: Some(st.local_peer_id),
                        },
                        &mut st.counters,
                    );
                }
            }
        }
        GameToNet::SendChat(text) if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::ChatMsg {
                    sender_peer_id: st.local_peer_id,
                    sender_name: st.name.clone(),
                    text,
                },
                &mut st.counters,
            );
        }
        GameToNet::RequestOwnership {
            object_guid,
            kind,
            lock,
        } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::OwnershipRequest {
                    object_guid,
                    kind,
                    lock,
                },
                &mut st.counters,
            );
        }
        GameToNet::ReleaseOwnership { object_guid } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::OwnershipRelease {
                    object_guid,
                    former_owner_peer_id: st.local_peer_id,
                },
                &mut st.counters,
            );
        }
        GameToNet::NotifySceneLoaded { scene_handle } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::SceneReady {
                    peer_id: st.local_peer_id,
                    scene_handle,
                },
                &mut st.counters,
            );
        }
        GameToNet::TriggerOneShotEffect { kind, pos, param } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableUnordered,
                &Packet::OneShotEffect { kind, pos, param },
                &mut st.counters,
            );
        }
        GameToNet::SpawnEntity(mut data) if st.local_peer_id != 0 => {
            data.spawner_peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::SpawnEntity(data),
                &mut st.counters,
            );
        }
        GameToNet::DespawnEntity { guid } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::DespawnEntity {
                    guid,
                    initiator_peer_id: st.local_peer_id,
                },
                &mut st.counters,
            );
        }
        GameToNet::ItemOwnerSync(mut data) if st.local_peer_id != 0 => {
            data.initiator_peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::ItemOwnerSync(data),
                &mut st.counters,
            );
        }
        GameToNet::ItemLockSync(mut data) if st.local_peer_id != 0 => {
            data.initiator_peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::ItemLockSync(data),
                &mut st.counters,
            );
        }
        GameToNet::ItemSecuritySync(mut data) if st.local_peer_id != 0 => {
            data.initiator_peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::ItemSecuritySync(data),
                &mut st.counters,
            );
        }
        GameToNet::ItemQuantitySync(mut data) if st.local_peer_id != 0 => {
            data.initiator_peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::ItemQuantitySync(data),
                &mut st.counters,
            );
        }
        GameToNet::TetherSync(mut data) if st.local_peer_id != 0 => {
            data.initiator_peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::TetherSync(data),
                &mut st.counters,
            );
        }
        GameToNet::LooseItemTransform(mut data) if st.local_peer_id != 0 => {
            data.owner_peer_id = st.local_peer_id;
            let ch = if data.settled {
                Channel::ReliableOrdered
            } else {
                Channel::UnreliableSequenced
            };
            client_send_pkt(
                client,
                ch,
                &Packet::LooseItemTransform(data),
                &mut st.counters,
            );
        }
        GameToNet::RequestEntityState { guid } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::RequestEntityState { guid },
                &mut st.counters,
            );
        }
        GameToNet::SendCharacterVitals { mut data, reliable } if st.local_peer_id != 0 => {
            data.peer_id = st.local_peer_id;
            let ch = if reliable {
                Channel::ReliableOrdered
            } else {
                Channel::UnreliableSequenced
            };
            client_send_pkt(
                client,
                ch,
                &Packet::CharacterVitalsSync(data),
                &mut st.counters,
            );
        }
        GameToNet::SendCharacterExpression(mut data) if st.local_peer_id != 0 => {
            data.peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::CharacterExpressionSync(data),
                &mut st.counters,
            );
        }
        GameToNet::SendCharacterSplats(mut data) if st.local_peer_id != 0 => {
            data.peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::CharacterSplatsSync(data),
                &mut st.counters,
            );
        }
        GameToNet::SendCharacterVocal(mut data) if st.local_peer_id != 0 => {
            data.peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableUnordered,
                &Packet::CharacterVocalSync(data),
                &mut st.counters,
            );
        }
        GameToNet::SendCharacterSpeech(mut data) if st.local_peer_id != 0 => {
            data.peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::CharacterSpeechSync(data),
                &mut st.counters,
            );
        }
        GameToNet::SendRagdollPose(mut data) if st.local_peer_id != 0 => {
            data.peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::UnreliableSequenced,
                &Packet::PlayerRagdollPose(data),
                &mut st.counters,
            );
        }
        GameToNet::SendCharacterAnimEvent(mut data) if st.local_peer_id != 0 => {
            data.peer_id = st.local_peer_id;
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::CharacterAnimEvent(data),
                &mut st.counters,
            );
        }
        GameToNet::SendPeerAction {
            target_peer_id,
            action,
        } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::PeerAction {
                    actor_peer_id: st.local_peer_id,
                    target_peer_id,
                    action,
                },
                &mut st.counters,
            );
        }
        GameToNet::SendCharacterSitState(sit) if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::CharacterSitSync {
                    peer_id: st.local_peer_id,
                    sit,
                },
                &mut st.counters,
            );
        }
        GameToNet::SendPeerDeviceControl {
            target_peer_id,
            command,
        } if st.local_peer_id != 0 => {
            client_send_pkt(
                client,
                Channel::ReliableOrdered,
                &Packet::PeerDeviceControl {
                    actor_peer_id: st.local_peer_id,
                    target_peer_id,
                    command,
                },
                &mut st.counters,
            );
        }
        GameToNet::Shutdown => return true,
        _ => {}
    }
    false
}

fn send_client_transform(
    client: &mut RenetClient,
    st: &mut ClientLoopState,
    seq: u16,
    t: LocalTransformSample,
) {
    client_send_pkt(
        client,
        Channel::UnreliableSequenced,
        &Packet::PlayerTransform {
            peer_id: st.local_peer_id,
            seq,
            timestamp_ms: t.timestamp_ms,
            pos: t.pos,
            rot: t.rot,
            vel: t.vel,
            look_dir: t.look_dir,
            stance: t.stance,
            anim_input: t.anim_input,
            anim_horiz_mag: t.anim_horiz_mag,
            is_grounded: t.is_grounded,
            control_mode: t.control_mode,
            arms_alternate: t.arms_alternate,
            arms_horizontal: t.arms_horizontal,
            arms_vertical: t.arms_vertical,
            guard_height: t.guard_height,
            override_arms_weight: t.override_arms_weight,
        },
        &mut st.counters,
    );
}
