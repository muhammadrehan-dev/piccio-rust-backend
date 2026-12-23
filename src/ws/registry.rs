use chrono::{DateTime, Utc};
use dashmap::DashMap;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::ws::protocol::ServerFrame;

#[derive(Clone)]
struct DeviceConn {
    conn_id: Uuid,
    tx: mpsc::UnboundedSender<ServerFrame>,
}

pub struct ConnectionRegistry {
    devices: DashMap<Uuid, DeviceConn>,
    user_devices: DashMap<Uuid, Vec<Uuid>>,
    /// target_user_id -> list of subscriber device_ids
    presence_subs: DashMap<Uuid, Vec<Uuid>>,
    /// subscriber device_id -> list of target_user_ids (for cleanup on disconnect)
    device_subs: DashMap<Uuid, Vec<Uuid>>,
}

impl ConnectionRegistry {
    pub fn new() -> Self {
        Self {
            devices: DashMap::new(),
            user_devices: DashMap::new(),
            presence_subs: DashMap::new(),
            device_subs: DashMap::new(),
        }
    }

    pub fn register(
        &self,
        user_id: Uuid,
        device_id: Uuid,
        conn_id: Uuid,
        tx: mpsc::UnboundedSender<ServerFrame>,
    ) {
        let was_offline = !self.is_user_online(user_id);
        self.devices.insert(device_id, DeviceConn { conn_id, tx });
        self.user_devices
            .entry(user_id)
            .and_modify(|list| {
                if !list.contains(&device_id) {
                    list.push(device_id);
                }
            })
            .or_insert_with(|| vec![device_id]);

        if was_offline {
            self.notify_presence(user_id, true, None);
        }
    }

    pub fn unregister(&self, user_id: Uuid, device_id: Uuid, conn_id: Uuid) -> bool {
        let should_remove = self
            .devices
            .get(&device_id)
            .map(|c| c.conn_id == conn_id)
            .unwrap_or(false);

        if !should_remove {
            return false;
        }

        self.devices.remove(&device_id);

        if let Some((_, targets)) = self.device_subs.remove(&device_id) {
            for target_uid in targets {
                if let Some(mut subs) = self.presence_subs.get_mut(&target_uid) {
                    subs.retain(|&id| id != device_id);
                    if subs.is_empty() {
                        drop(subs);
                        self.presence_subs.remove(&target_uid);
                    }
                }
            }
        }

        let mut went_offline = false;
        if let Some(mut list) = self.user_devices.get_mut(&user_id) {
            list.retain(|&id| id != device_id);
            if list.is_empty() {
                drop(list);
                self.user_devices.remove(&user_id);
                went_offline = true;
            }
        }
        went_offline
    }

    pub fn unregister_device(&self, user_id: Uuid, device_id: Uuid) {
        if let Some(conn) = self.devices.get(&device_id) {
            let cid = conn.conn_id;
            drop(conn);
            let _ = self.unregister(user_id, device_id, cid);
        }
    }

    pub fn subscribe_presence(&self, subscriber_device_id: Uuid, target_user_ids: &[Uuid]) {
        for &target_uid in target_user_ids {
            self.presence_subs
                .entry(target_uid)
                .and_modify(|subs| {
                    if !subs.contains(&subscriber_device_id) {
                        subs.push(subscriber_device_id);
                    }
                })
                .or_insert_with(|| vec![subscriber_device_id]);

            self.device_subs
                .entry(subscriber_device_id)
                .and_modify(|targets| {
                    if !targets.contains(&target_uid) {
                        targets.push(target_uid);
                    }
                })
                .or_insert_with(|| vec![target_uid]);
        }
    }

    pub fn notify_presence(
        &self,
        user_id: Uuid,
        is_online: bool,
        last_seen_at: Option<DateTime<Utc>>,
    ) {
        if let Some(subs) = self.presence_subs.get(&user_id) {
            let frame = ServerFrame::Presence {
                user_id,
                is_online,
                last_seen_at,
            };
            for &sub_device_id in subs.iter() {
                let _ = self.send_to_device(sub_device_id, frame.clone());
            }
        }
    }

    pub fn send_to_device(&self, device_id: Uuid, frame: ServerFrame) -> bool {
        if let Some(conn) = self.devices.get(&device_id) {
            conn.tx.send(frame).is_ok()
        } else {
            false
        }
    }

    pub fn send_to_user(&self, user_id: Uuid, frame: ServerFrame) -> usize {
        let mut delivered = 0;
        if let Some(device_ids) = self.user_devices.get(&user_id) {
            for &device_id in device_ids.iter() {
                if self.send_to_device(device_id, frame.clone()) {
                    delivered += 1;
                }
            }
        }
        delivered
    }

    pub fn is_user_online(&self, user_id: Uuid) -> bool {
        self.user_devices
            .get(&user_id)
            .map(|d| !d.is_empty())
            .unwrap_or(false)
    }

    pub fn online_user_count(&self) -> usize {
        self.user_devices.len()
    }

    pub fn online_device_count(&self) -> usize {
        self.devices.len()
    }

    pub fn disconnect_user(&self, user_id: Uuid) {
        if let Some((_, device_ids)) = self.user_devices.remove(&user_id) {
            for device_id in device_ids {
                self.devices.remove(&device_id);
            }
        }
    }

    pub fn revoke_other_devices(&self, user_id: Uuid, keep_device_id: Uuid) {
        let mut to_remove = Vec::new();
        if let Some(mut list) = self.user_devices.get_mut(&user_id) {
            list.retain(|&id| {
                if id != keep_device_id {
                    to_remove.push(id);
                    false
                } else {
                    true
                }
            });
        }
        for old_device_id in to_remove {
            if let Some((_, conn)) = self.devices.remove(&old_device_id) {
                let _ = conn.tx.send(ServerFrame::SessionRevoked {
                    reason: "logged_in_on_new_device".to_string(),
                });
            }
            if let Some((_, targets)) = self.device_subs.remove(&old_device_id) {
                for target_uid in targets {
                    if let Some(mut subs) = self.presence_subs.get_mut(&target_uid) {
                        subs.retain(|&id| id != old_device_id);
                    }
                }
            }
        }
    }
}
