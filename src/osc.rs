use anyhow::Result;
use rosc::{decoder, encoder, OscMessage, OscPacket, OscType};
use std::net::UdpSocket;

pub fn encode_message(address: &str, value: &str) -> Result<Vec<u8>> {
    let packet = OscPacket::Message(OscMessage {
        addr: address.to_string(),
        args: vec![OscType::String(value.to_string())],
    });
    Ok(encoder::encode(&packet)?)
}

pub fn encode_float_message(address: &str, value: f32) -> Result<Vec<u8>> {
    let packet = OscPacket::Message(OscMessage {
        addr: address.to_string(),
        args: vec![OscType::Float(value)],
    });
    Ok(encoder::encode(&packet)?)
}

pub const DECK_ADDRESS: &str = "/cannelloni/deck";

pub fn encode_deck_message(preset: &str, video_id: &str) -> Result<Vec<u8>> {
    let packet = OscPacket::Message(OscMessage {
        addr: DECK_ADDRESS.to_string(),
        args: vec![
            OscType::String(preset.to_string()),
            OscType::String(video_id.to_string()),
        ],
    });
    Ok(encoder::encode(&packet)?)
}

/// Bundles are not unwrapped; only a bare message is accepted.
pub fn decode_deck_message(buf: &[u8]) -> Option<(String, String)> {
    let (_rest, packet) = decoder::decode_udp(buf).ok()?;
    let OscPacket::Message(message) = packet else {
        return None;
    };
    if message.addr != DECK_ADDRESS {
        return None;
    }
    match message.args.as_slice() {
        [OscType::String(preset), OscType::String(video_id)] => {
            Some((preset.clone(), video_id.clone()))
        }
        _ => None,
    }
}

pub const SYNC_ADDRESS: &str = "/cannelloni/sync";

pub fn encode_sync_message(preset: &str, pos: f32, rate: f32, score: f32) -> Result<Vec<u8>> {
    let packet = OscPacket::Message(OscMessage {
        addr: SYNC_ADDRESS.to_string(),
        args: vec![
            OscType::String(preset.to_string()),
            OscType::Float(pos),
            OscType::Float(rate),
            OscType::Float(score),
        ],
    });
    Ok(encoder::encode(&packet)?)
}

pub fn send_sync(
    host: &str,
    port: u16,
    preset: &str,
    pos: f32,
    rate: f32,
    score: f32,
) -> Result<()> {
    let buf = encode_sync_message(preset, pos, rate, score)?;
    send_packet(host, port, &buf)
}

pub fn send(host: &str, port: u16, address: &str, value: &str) -> Result<()> {
    let buf = encode_message(address, value)?;
    send_packet(host, port, &buf)
}

pub fn send_float(host: &str, port: u16, address: &str, value: f32) -> Result<()> {
    let buf = encode_float_message(address, value)?;
    send_packet(host, port, &buf)
}

fn send_packet(host: &str, port: u16, buf: &[u8]) -> Result<()> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.send_to(buf, (host, port))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(addr: &str, args: Vec<OscType>) -> Vec<u8> {
        encoder::encode(&OscPacket::Message(OscMessage {
            addr: addr.into(),
            args,
        }))
        .unwrap()
    }

    #[test]
    fn decodes_deck_message() {
        let buf = encode_deck_message("P1", "abc").unwrap();
        assert_eq!(decode_deck_message(&buf), Some(("P1".into(), "abc".into())));
    }

    #[test]
    fn deck_decoder_rejects_other_addresses_and_shapes() {
        let s = |v: &str| OscType::String(v.into());
        let wrong_addr = encode("/cannelloni/other", vec![s("P1"), s("abc")]);
        let wrong_type = encode("/cannelloni/deck", vec![s("P1"), OscType::Int(3)]);
        let too_few = encode("/cannelloni/deck", vec![s("P1")]);
        let too_many = encode("/cannelloni/deck", vec![s("P1"), s("a"), s("b")]);
        for buf in [wrong_addr, wrong_type, too_few, too_many, b"junk".to_vec()] {
            assert_eq!(decode_deck_message(&buf), None);
        }
    }

    fn sync_args(buf: &[u8]) -> (String, Vec<OscType>) {
        let (_rest, packet) = decoder::decode_udp(buf).unwrap();
        match packet {
            OscPacket::Message(m) => (m.addr, m.args),
            _ => panic!("expected a message"),
        }
    }

    fn expected_sync_args() -> Vec<OscType> {
        vec![
            OscType::String("P2".into()),
            OscType::Float(56.89),
            OscType::Float(1.06),
            OscType::Float(0.43),
        ]
    }

    #[test]
    fn encodes_sync_message() {
        let buf = encode_sync_message("P2", 56.89, 1.06, 0.43).unwrap();
        assert_eq!(
            sync_args(&buf),
            ("/cannelloni/sync".to_string(), expected_sync_args())
        );
    }

    #[test]
    fn send_sync_delivers_over_udp() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = receiver.local_addr().unwrap().port();
        send_sync("127.0.0.1", port, "P2", 56.89, 1.06, 0.43).unwrap();
        let mut buf = [0u8; 1024];
        let (n, _src) = receiver.recv_from(&mut buf).unwrap();
        assert_eq!(
            sync_args(&buf[..n]),
            ("/cannelloni/sync".to_string(), expected_sync_args())
        );
    }

    #[test]
    fn encodes_single_string_arg() {
        let buf = encode_message("/cannelloni/search", "Mirin Sheeno - Harmony").unwrap();
        let (_rest, packet) = decoder::decode_udp(&buf).unwrap();
        match packet {
            OscPacket::Message(m) => {
                assert_eq!(m.addr, "/cannelloni/search");
                assert_eq!(
                    m.args,
                    vec![OscType::String("Mirin Sheeno - Harmony".into())]
                );
            }
            _ => panic!("expected a message"),
        }
    }

    #[test]
    fn encodes_single_float_arg() {
        let buf = encode_float_message("/ziti/offset", 160.36).unwrap();
        let (_rest, packet) = decoder::decode_udp(&buf).unwrap();
        match packet {
            OscPacket::Message(m) => {
                assert_eq!(m.addr, "/ziti/offset");
                assert_eq!(m.args, vec![OscType::Float(160.36)]);
            }
            _ => panic!("expected a message"),
        }
    }

    #[test]
    fn send_float_delivers_over_udp() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = receiver.local_addr().unwrap();

        send_float("127.0.0.1", addr.port(), "/ziti/offset", 88.5).unwrap();

        let mut buf = [0u8; 1024];
        let (n, _src) = receiver.recv_from(&mut buf).unwrap();
        let (_rest, packet) = decoder::decode_udp(&buf[..n]).unwrap();
        match packet {
            OscPacket::Message(m) => {
                assert_eq!(m.addr, "/ziti/offset");
                assert_eq!(m.args, vec![OscType::Float(88.5)]);
            }
            _ => panic!("expected a message"),
        }
    }

    #[test]
    fn send_delivers_over_udp() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = receiver.local_addr().unwrap();

        send("127.0.0.1", addr.port(), "/cannelloni/search", "hello").unwrap();

        let mut buf = [0u8; 1024];
        let (n, _src) = receiver.recv_from(&mut buf).unwrap();
        let (_rest, packet) = decoder::decode_udp(&buf[..n]).unwrap();
        match packet {
            OscPacket::Message(m) => {
                assert_eq!(m.addr, "/cannelloni/search");
                assert_eq!(m.args, vec![OscType::String("hello".into())]);
            }
            _ => panic!("expected a message"),
        }
    }
}
