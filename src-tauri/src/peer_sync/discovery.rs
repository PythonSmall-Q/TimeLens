//! Opt-in LAN discovery. Advertisements are routing hints, not peer identities.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr, SocketAddrV6};

use mdns_sd::{DaemonStatus, Receiver, ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::Serialize;
use uuid::Uuid;

const SERVICE_TYPE: &str = "_timelens._tcp.local.";
const MAX_PEERS: usize = 256;
const MAX_ADDRESSES: usize = 16;
const MAX_EVENTS_PER_POLL: usize = 512;

#[derive(Clone, Debug, Serialize)]
pub struct DiscoveryCandidate {
    pub instance: String,
    pub addresses: Vec<String>,
}

/// A discovery daemon must only be started after the user enables LAN sync.
/// Its random per-run name does not contain account or device identifiers.
pub struct Discovery {
    daemon: Option<ServiceDaemon>,
    events: Receiver<ServiceEvent>,
    own_fullname: String,
    candidates: BTreeMap<String, DiscoveryCandidate>,
}

impl Discovery {
    pub fn start(port: u16) -> Result<Self, String> {
        if port == 0 {
            return Err("discovery requires an active listener port".into());
        }
        let label = format!("timelens-{}", Uuid::new_v4().simple());
        let hostname = format!("{label}.local.");
        let service = ServiceInfo::new(
            SERVICE_TYPE,
            &label,
            &hostname,
            "",
            port,
            None::<std::collections::HashMap<String, String>>,
        )
        .map_err(|error| format!("invalid discovery service: {error}"))?
        .enable_addr_auto();
        let own_fullname = service.get_fullname().to_owned();
        let daemon = ServiceDaemon::new()
            .map_err(|error| format!("could not start LAN discovery: {error}"))?;
        let events = match daemon.browse(SERVICE_TYPE) {
            Ok(events) => events,
            Err(error) => {
                if let Err(shutdown) = daemon.shutdown() {
                    log::warn!("Failed to stop LAN discovery after browse failure: {shutdown}");
                }
                return Err(format!("could not browse LAN devices: {error}"));
            }
        };
        if let Err(error) = daemon.register(service) {
            if let Err(shutdown) = daemon.shutdown() {
                log::warn!("Failed to stop LAN discovery after registration failure: {shutdown}");
            }
            return Err(format!("could not advertise LAN device: {error}"));
        }
        Ok(Self {
            daemon: Some(daemon),
            events,
            own_fullname,
            candidates: BTreeMap::new(),
        })
    }

    /// Returns untrusted addresses. Every connection still requires pairing and authentication.
    pub fn poll(&mut self) -> Result<Vec<DiscoveryCandidate>, String> {
        for _ in 0..MAX_EVENTS_PER_POLL {
            let event = match self.events.try_recv() {
                Ok(event) => event,
                Err(error) => {
                    if self.events.is_disconnected() {
                        return Err(format!("LAN discovery stopped unexpectedly: {error}"));
                    }
                    break;
                }
            };
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    if info.fullname.eq_ignore_ascii_case(&self.own_fullname)
                        || info.fullname.len() > 255
                        || info.port == 0
                    {
                        continue;
                    }
                    let addresses: BTreeSet<String> = info
                        .addresses
                        .iter()
                        .filter_map(|address| candidate_address(address, info.port))
                        .take(MAX_ADDRESSES)
                        .collect();
                    Self::update_candidate(&mut self.candidates, info.fullname, addresses)?;
                }
                ServiceEvent::ServiceRemoved(_, fullname) => {
                    self.candidates.remove(&fullname);
                }
                _ => {}
            }
        }
        Ok(self.candidates.values().cloned().collect())
    }

    fn update_candidate(
        candidates: &mut BTreeMap<String, DiscoveryCandidate>,
        instance: String,
        addresses: BTreeSet<String>,
    ) -> Result<(), String> {
        if addresses.is_empty() {
            candidates.remove(&instance);
            return Ok(());
        }
        if !candidates.contains_key(&instance) && candidates.len() >= MAX_PEERS {
            return Err("too many LAN discovery results".into());
        }
        candidates.insert(
            instance.clone(),
            DiscoveryCandidate {
                instance,
                addresses: addresses.into_iter().collect(),
            },
        );
        Ok(())
    }

    pub fn stop(mut self) -> Result<(), String> {
        if let Some(daemon) = self.daemon.take() {
            let stopped = daemon
                .shutdown()
                .map_err(|error| format!("could not stop LAN discovery: {error}"))?;
            match stopped.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(DaemonStatus::Shutdown) => {}
                Ok(other) => return Err(format!("unexpected LAN discovery status: {other:?}")),
                Err(error) => return Err(format!("LAN discovery did not stop: {error}")),
            }
        }
        Ok(())
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            if let Err(error) = daemon.shutdown() {
                log::warn!("Could not stop LAN discovery: {error}");
            }
        }
    }
}

fn candidate_address(address: &ScopedIp, port: u16) -> Option<String> {
    let ip = address.to_ip_addr();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return None;
    }
    match address {
        ScopedIp::V4(_) => Some(SocketAddr::new(ip, port).to_string()),
        ScopedIp::V6(v6) => {
            let IpAddr::V6(ipv6) = ip else {
                return None;
            };
            if ipv6.is_unicast_link_local() && v6.scope_id().index == 0 {
                return None;
            }
            Some(SocketAddrV6::new(ipv6, port, 0, v6.scope_id().index).to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_discovery_without_a_listener() {
        assert!(Discovery::start(0).is_err());
    }

    #[test]
    fn filters_unusable_addresses_and_keeps_lan_addresses() {
        let parse = |text: &str| ScopedIp::from(text.parse::<IpAddr>().unwrap());
        assert_eq!(candidate_address(&parse("127.0.0.1"), 1234), None);
        assert_eq!(candidate_address(&parse("0.0.0.0"), 1234), None);
        assert_eq!(candidate_address(&parse("224.0.0.1"), 1234), None);
        assert_eq!(
            candidate_address(&parse("192.168.1.2"), 1234).as_deref(),
            Some("192.168.1.2:1234")
        );
        assert_eq!(candidate_address(&parse("fe80::1"), 1234), None);
        assert_eq!(
            candidate_address(&parse("fd00::1"), 1234).as_deref(),
            Some("[fd00::1]:1234")
        );
    }

    #[test]
    fn address_change_replaces_only_the_untrusted_hint() {
        let mut candidates = BTreeMap::new();
        let instance = "device._timelens._tcp.local.".to_string();
        Discovery::update_candidate(
            &mut candidates,
            instance.clone(),
            ["192.168.1.2:45123".to_string()].into_iter().collect(),
        )
        .unwrap();
        Discovery::update_candidate(
            &mut candidates,
            instance.clone(),
            ["192.168.1.3:45123".to_string()].into_iter().collect(),
        )
        .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[&instance].addresses, vec!["192.168.1.3:45123"]);
        Discovery::update_candidate(&mut candidates, instance, BTreeSet::new()).unwrap();
        assert!(candidates.is_empty());
    }

    #[test]
    fn two_daemons_discover_each_other_as_untrusted_hints() {
        let listener_a = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let listener_b = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let mut a = Discovery::start(listener_a.local_addr().unwrap().port()).unwrap();
        let mut b = Discovery::start(listener_b.local_addr().unwrap().port()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut seen_a = false;
        let mut seen_b = false;
        while std::time::Instant::now() < deadline && !(seen_a && seen_b) {
            seen_a |= a
                .poll()
                .unwrap()
                .iter()
                .any(|entry| entry.instance == b.own_fullname);
            seen_b |= b
                .poll()
                .unwrap()
                .iter()
                .any(|entry| entry.instance == a.own_fullname);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        a.stop().unwrap();
        b.stop().unwrap();
        assert!(seen_a && seen_b, "both daemons must discover the other");
    }
}
