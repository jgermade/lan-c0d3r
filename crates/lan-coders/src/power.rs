//! Powering machines on. Wake-on-LAN is the only method so far: Macs wake
//! from sleep, N100s from shutdown (see docs/machine-setup.md).

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex};

use crate::net::{self, MacAddress, Route};

pub const DEFAULT_WOL_PORT: u16 = 9;

/// Each packet is sent this many times: UDP over Wi-Fi drops some.
const REPEATS: usize = 3;

/// The magic packet: six `0xff` bytes, then the MAC address sixteen times.
pub fn magic_packet(mac: MacAddress) -> [u8; 102] {
    let mut packet = [0xff; 102];
    for chunk in packet[6..].chunks_exact_mut(6) {
        chunk.copy_from_slice(&mac.0);
    }
    packet
}

/// Where to send a machine's magic packet: its configured target or, without
/// one, the broadcast of its connected subnet (every connected subnet when its
/// address is unknown); and always the limited broadcast `255.255.255.255`.
pub fn wake_targets(
    configured: Option<Ipv4Addr>,
    port: Option<u16>,
    machine_address: Option<Ipv4Addr>,
    routes: &[Route],
) -> Vec<SocketAddrV4> {
    let port = port.unwrap_or(DEFAULT_WOL_PORT);
    let mut addresses = match (configured, machine_address) {
        (Some(target), _) => vec![target],
        (None, Some(address)) => net::subnet_broadcast(routes, address).into_iter().collect(),
        (None, None) => net::connected_broadcasts(routes),
    };
    addresses.push(Ipv4Addr::BROADCAST);
    addresses.dedup();
    addresses
        .into_iter()
        .map(|address| SocketAddrV4::new(address, port))
        .collect()
}

/// What happened to one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendResult {
    pub target: SocketAddrV4,
    pub error: Option<String>,
}

/// Packets a `WolSender::Recording` kept, with where they would have gone.
pub type SentPackets = Arc<Mutex<Vec<(Vec<u8>, SocketAddrV4)>>>;

/// Sends magic packets. `Recording` keeps them instead, for tests.
#[derive(Clone, Default)]
pub enum WolSender {
    #[default]
    Udp,
    Recording(SentPackets),
}

impl WolSender {
    pub fn recording() -> (Self, SentPackets) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        (WolSender::Recording(Arc::clone(&sent)), sent)
    }

    pub async fn send(&self, packet: &[u8], targets: &[SocketAddrV4]) -> Vec<SendResult> {
        match self {
            WolSender::Udp => send_udp(packet, targets).await,
            WolSender::Recording(sent) => {
                let mut sent = sent.lock().unwrap();
                targets
                    .iter()
                    .map(|target| {
                        sent.push((packet.to_vec(), *target));
                        SendResult {
                            target: *target,
                            error: None,
                        }
                    })
                    .collect()
            }
        }
    }
}

/// Sends `packet` to every target over UDP, with broadcast allowed. A target
/// that fails does not stop the others.
pub async fn send_udp(packet: &[u8], targets: &[SocketAddrV4]) -> Vec<SendResult> {
    let socket = match tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
        Ok(socket) => socket,
        Err(error) => {
            return targets
                .iter()
                .map(|target| SendResult {
                    target: *target,
                    error: Some(format!("could not open a UDP socket: {error}")),
                })
                .collect();
        }
    };
    if let Err(error) = socket.set_broadcast(true) {
        tracing::warn!(%error, "could not allow broadcast on the UDP socket");
    }
    let mut results = Vec::with_capacity(targets.len());
    for target in targets {
        let mut error = None;
        for _ in 0..REPEATS {
            if let Err(failure) = socket.send_to(packet, target).await {
                error = Some(failure.to_string());
                break;
            }
        }
        results.push(SendResult {
            target: *target,
            error,
        });
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: MacAddress = MacAddress([0x00, 0x1b, 0x63, 0x84, 0x45, 0xe6]);

    #[test]
    fn the_magic_packet_is_ff_then_sixteen_macs() {
        let packet = magic_packet(MAC);
        assert_eq!(packet.len(), 102);
        assert_eq!(&packet[..6], &[0xff; 6]);
        for repetition in packet[6..].chunks(6) {
            assert_eq!(repetition, &MAC.0);
        }
    }

    fn connected(destination: [u8; 4], mask: [u8; 4], interface: &str) -> Route {
        Route {
            interface: interface.to_string(),
            destination: destination.into(),
            gateway: Ipv4Addr::UNSPECIFIED,
            mask: mask.into(),
        }
    }

    #[test]
    fn targets_by_what_is_known() {
        let routes = [
            connected([192, 168, 1, 0], [255, 255, 255, 0], "wlan0"),
            connected([172, 17, 0, 0], [255, 255, 0, 0], "docker0"),
        ];
        let target = |a, b, c, d, port| SocketAddrV4::new(Ipv4Addr::new(a, b, c, d), port);

        assert_eq!(
            wake_targets(None, None, Some(Ipv4Addr::new(192, 168, 1, 20)), &routes),
            vec![target(192, 168, 1, 255, 9), target(255, 255, 255, 255, 9)]
        );
        assert_eq!(
            wake_targets(Some(Ipv4Addr::new(10, 0, 0, 255)), Some(7), None, &routes),
            vec![target(10, 0, 0, 255, 7), target(255, 255, 255, 255, 7)]
        );
        assert_eq!(
            wake_targets(None, None, None, &routes),
            vec![
                target(172, 17, 255, 255, 9),
                target(192, 168, 1, 255, 9),
                target(255, 255, 255, 255, 9)
            ]
        );
        assert_eq!(
            wake_targets(None, None, Some(Ipv4Addr::new(10, 1, 1, 1)), &[]),
            vec![target(255, 255, 255, 255, 9)],
            "no route: the limited broadcast only"
        );
    }

    #[tokio::test]
    async fn packets_really_go_out_over_udp() {
        let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let std::net::SocketAddr::V4(address) = receiver.local_addr().unwrap() else {
            unreachable!()
        };
        let packet = magic_packet(MAC);
        let results = send_udp(&packet, &[address]).await;
        assert_eq!(
            results,
            vec![SendResult {
                target: address,
                error: None
            }]
        );

        let mut buffer = [0u8; 200];
        for _ in 0..REPEATS {
            let (len, _) = receiver.recv_from(&mut buffer).await.unwrap();
            assert_eq!(&buffer[..len], &packet[..]);
        }
    }
}
