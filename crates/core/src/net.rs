//! Local network address discovery.

use std::net::{IpAddr, Ipv4Addr};

#[derive(Debug, Clone, serde::Serialize)]
pub struct LanAddr {
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub interface: String,
}

const VIRTUAL_HINTS: &[&str] = &[
    "vethernet", "virtualbox", "vmware", "vbox", "wsl", "docker", "hyper-v", "loopback",
    "tailscale", "zerotier", "utun", "vmnet", "br-", "virbr", "tap", "tun",
];

/// Private IPv4 addresses of this machine, best candidate (real Wi-Fi/Ethernet) first.
pub fn lan_addrs() -> Vec<LanAddr> {
    let mut out: Vec<(i32, LanAddr)> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) if v4.ip.is_private() => {
                let prefix = u32::from(v4.netmask).count_ones() as u8;
                let name = i.name.to_lowercase();
                let mut score = 0;
                if VIRTUAL_HINTS.iter().any(|h| name.contains(h)) {
                    score += 100;
                }
                if !(v4.ip.octets()[0] == 192 && v4.ip.octets()[1] == 168) {
                    score += 1;
                }
                Some((score, LanAddr { ip: v4.ip, prefix, interface: i.name }))
            }
            _ => None,
        })
        .collect();
    out.sort_by_key(|(s, _)| *s);
    out.into_iter().map(|(_, a)| a).collect()
}

pub fn primary_ip() -> IpAddr {
    lan_addrs()
        .first()
        .map(|a| IpAddr::V4(a.ip))
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}
