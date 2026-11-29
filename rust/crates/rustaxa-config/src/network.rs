//! Resolve transient P2P overrides and validate peer addresses before host startup.

use crate::arguments::{assign, single_value};
use crate::node_settings::{BootPeer, NetworkSettings};
use anyhow::{Context, Result, anyhow, ensure};
use std::net::{IpAddr, Ipv6Addr};

#[derive(Default)]
pub(super) struct NetworkOverrides {
    port: Option<u16>,
    public_ip: Option<String>,
    boot_nodes: Option<Vec<BootPeer>>,
    boot_nodes_append: Option<Vec<BootPeer>>,
}

impl NetworkOverrides {
    pub(super) fn parse_option(&mut self, flag: &str, values: &[&str]) -> Result<bool> {
        match flag {
            "--port" => {
                let port = single_value(flag, values)?
                    .parse()
                    .context("invalid --port")?;
                assign(&mut self.port, port, flag)?;
            }
            "--public-ip" => assign(
                &mut self.public_ip,
                single_value(flag, values)?.to_owned(),
                flag,
            )?,
            "--boot-nodes" | "--boot-nodes-append" => {
                ensure!(!values.is_empty(), "{flag} requires a peer");
                let peers = values
                    .iter()
                    .map(|value| parse_peer(value))
                    .collect::<Result<_>>()?;
                if flag == "--boot-nodes" {
                    assign(&mut self.boot_nodes, peers, flag)?;
                } else {
                    assign(&mut self.boot_nodes_append, peers, flag)?;
                }
                ensure!(
                    self.boot_nodes.is_none() || self.boot_nodes_append.is_none(),
                    "--boot-nodes conflicts with --boot-nodes-append"
                );
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Writes selected boot peers into the validated document. Runtime listener
    /// overrides and the operator's spelling of unchanged peer IDs stay intact.
    pub(super) fn persist(
        &self,
        document: &mut toml_edit::DocumentMut,
        effective: &NetworkSettings,
    ) -> Result<()> {
        use crate::toml_rows::{row_at, set_scalar, truncate};
        if self.boot_nodes.is_none() && self.boot_nodes_append.is_none() {
            return Ok(());
        }
        let rows = &mut document["network"]["boot_nodes"];
        for (index, peer) in effective.boot_nodes.iter().enumerate() {
            if self
                .boot_nodes_append
                .as_ref()
                .is_some_and(|selected| !selected.iter().any(|update| update.id == peer.id))
            {
                continue;
            }
            let row = row_at(rows, index)?;
            let same_id = row
                .get("id")
                .and_then(toml_edit::Item::as_str)
                .is_some_and(|id| {
                    id.strip_prefix("0x")
                        .unwrap_or(id)
                        .eq_ignore_ascii_case(&peer.id)
                });
            if !same_id {
                set_scalar(&mut row["id"], peer.id.as_str());
            }
            set_scalar(&mut row["ip"], peer.ip.as_str());
            set_scalar(&mut row["port"], i64::from(peer.port));
        }
        if self.boot_nodes.is_some() {
            truncate(rows, effective.boot_nodes.len())?;
        }
        Ok(())
    }

    /// A zero CLI port and an empty CLI public IP preserve the file setting.
    /// Append updates peers with the same ID and preserves file order.
    pub(super) fn apply(&self, network: &mut NetworkSettings) -> Result<()> {
        if let Some(port) = self.port.filter(|port| *port != 0) {
            network.listen_port = port;
        }
        if let Some(ip) = self.public_ip.as_ref().filter(|ip| !ip.is_empty()) {
            network.public_ip.clone_from(ip);
        }
        if !network.public_ip.is_empty() {
            network
                .public_ip
                .parse::<IpAddr>()
                .context("invalid network.public_ip")?;
        }

        if let Some(peers) = &self.boot_nodes {
            network.boot_nodes.clone_from(peers);
        }
        for peer in &mut network.boot_nodes {
            normalize_id(&mut peer.id)?;
        }
        for peer in self.boot_nodes_append.iter().flatten() {
            let mut found = false;
            for existing in &mut network.boot_nodes {
                if existing.id == peer.id {
                    existing.clone_from(peer);
                    found = true;
                }
            }
            if !found {
                network.boot_nodes.push(peer.clone());
            }
        }
        for peer in &network.boot_nodes {
            validate_peer(peer)?;
        }
        for id in &mut network.priority_nodes {
            normalize_id(id)?;
        }
        Ok(())
    }
}

fn parse_peer(value: &str) -> Result<BootPeer> {
    let (address, id) = value
        .split_once('/')
        .ok_or_else(|| anyhow!("boot peer requires host:port/id"))?;
    let (host, port) = address
        .rsplit_once(':')
        .ok_or_else(|| anyhow!("boot peer requires a port"))?;
    let ip = if let Some(inner) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        inner
            .parse::<Ipv6Addr>()
            .context("invalid bracketed boot peer IPv6 address")?
            .to_string()
    } else {
        ensure!(
            !host.contains(':'),
            "enclose a boot peer IPv6 address in brackets"
        );
        host.to_owned()
    };
    let mut peer = BootPeer {
        id: id.to_owned(),
        ip,
        port: port.parse().context("invalid boot peer port")?,
    };
    normalize_id(&mut peer.id)?;
    validate_peer(&peer)?;
    Ok(peer)
}

fn normalize_id(id: &mut String) -> Result<()> {
    let digits = id.strip_prefix("0x").unwrap_or(id);
    ensure!(
        digits.len() == 128 && digits.bytes().all(|digit| digit.is_ascii_hexdigit()),
        "peer ID must contain 128 hexadecimal digits"
    );
    *id = digits.to_ascii_lowercase();
    Ok(())
}

fn validate_peer(peer: &BootPeer) -> Result<()> {
    ensure!(peer.port != 0, "boot peer port must be greater than zero");
    if peer.ip.parse::<IpAddr>().is_ok() {
        return Ok(());
    }
    let host = peer.ip.strip_suffix('.').unwrap_or(&peer.ip);
    ensure!(
        host.len() <= 253
            && host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
            }),
        "invalid boot peer host"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
