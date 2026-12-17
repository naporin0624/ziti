use rosc::{decoder, OscPacket, OscType};
use std::net::UdpSocket;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use ziti::osc::encode_deck_message;
use ziti::sync::capture::mono_now;
use ziti::sync::run::{run_sync_while, SyncSettings};

const RUN_SECS: f64 = 30.0;
const MIN_ACCEPTS: usize = 5;
const MAX_SPREAD_SECS: f64 = 0.1;

struct Program {
    path: String,
    video_id: String,
    start: f64,
    rate: f64,
    output_index: String,
    device: String,
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn required(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

fn program_from_env() -> Program {
    Program {
        path: required("ZITI_SYNC_PROGRAM"),
        video_id: required("ZITI_SYNC_VIDEO_ID"),
        start: env_or("ZITI_SYNC_PROGRAM_START", "0").parse().unwrap(),
        rate: env_or("ZITI_SYNC_PROGRAM_RATE", "1").parse().unwrap(),
        output_index: required("ZITI_SYNC_OUTPUT_INDEX"),
        device: env_or("ZITI_SYNC_DEVICE", "VB-Cable"),
    }
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn play(program: &Program) -> Child {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-re", "-i"])
        .arg(&program.path)
        .args(["-f", "audiotoolbox", "-audio_device_index"])
        .arg(&program.output_index)
        .arg("-")
        .stdin(Stdio::null())
        .spawn()
        .expect("spawn ffmpeg")
}

fn sync_args(buf: &[u8]) -> Option<(f64, f64, f64)> {
    let (_rest, OscPacket::Message(m)) = decoder::decode_udp(buf).ok()? else {
        return None;
    };
    match m.args.as_slice() {
        [OscType::String(_), OscType::Float(pos), OscType::Float(rate), OscType::Float(score)] => {
            Some((f64::from(*pos), f64::from(*rate), f64::from(*score)))
        }
        _ => None,
    }
}

fn collect_syncs(socket: UdpSocket, out: mpsc::Sender<(f64, f64, f64, f64)>) {
    let mut buf = [0u8; 1024];
    while let Ok((n, _)) = socket.recv_from(&mut buf) {
        let at = mono_now();
        if let Some((pos, rate, score)) = sync_args(&buf[..n]) {
            let _ = out.send((at, pos, rate, score));
        }
    }
}

/// Plays a program file into a loopback device and compares each sent position
/// with the program's own clock. See README "Development" for the setup.
#[test]
#[ignore = "requires ffmpeg, a loopback audio device and microphone permission"]
fn sync_follows_a_program_played_into_a_loopback_device() {
    let program = program_from_env();
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs_f64(RUN_SECS + 5.0)))
        .unwrap();
    let cfg = SyncSettings {
        device: Some(program.device.clone()),
        deck_port: free_udp_port(),
        deck_host: "127.0.0.1".to_string(),
        window: 6.0,
        interval: 2.0,
        osc_host: "127.0.0.1".into(),
        osc_port: receiver.local_addr().unwrap().port(),
        dry_run: false,
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || collect_syncs(receiver, tx));
    let deck = encode_deck_message("P1", &program.video_id).unwrap();
    let deck_port = cfg.deck_port;
    let mut player = None;
    let started = mono_now();
    run_sync_while(&cfg, || {
        if player.is_none() {
            UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .send_to(&deck, ("127.0.0.1", deck_port))
                .unwrap();
        }
        player.get_or_insert_with(|| (play(&program), mono_now()));
        mono_now() - started < RUN_SECS
    })
    .unwrap();
    let (mut child, played_at) = player.unwrap();
    let _ = child.kill();
    let residuals: Vec<f64> = rx
        .try_iter()
        .map(|(at, pos, rate, score)| {
            let truth = program.start + (at - played_at) * program.rate;
            println!(
                "t={:6.2} pos={pos:8.3} truth={truth:8.3} err={:+.3} rate={rate:.3} score={score:.2}",
                at - played_at,
                pos - truth
            );
            pos - truth
        })
        .collect();
    assert!(
        residuals.len() >= MIN_ACCEPTS,
        "only {} accepts",
        residuals.len()
    );
    let mean = residuals.iter().sum::<f64>() / residuals.len() as f64;
    let lo = residuals.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = residuals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    println!(
        "n={} mean={mean:+.4} min={lo:+.4} max={hi:+.4}",
        residuals.len()
    );
    assert!(hi - lo < MAX_SPREAD_SECS, "spread {:.3}", hi - lo);
}
