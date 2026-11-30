//! `nudge mirror-bench`: the real-time channel with generated frames.
//!
//! The sender behaves like the phone: frames sized for the bitrate (busy
//! pictures, so sizes vary), intra-refresh instead of periodic keyframes,
//! and the bitrate following the network (`RateControl`, as
//! `Core.mirrorRate`). `--net` simulates a bad network (`realtime::Impairment`).
//!
//! The receiver reports what a person would notice: delay (and how much it
//! swings), freezes and stutters (long gaps between pictures), and damaged
//! pictures (shown after a lost frame, until intra-refresh heals it).

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use nudge_core::realtime::{Config, Event, Impairment, OutFrame, RateControl, Session, Stats};
use nudge_core::{Identity, Tls, TrustedPeers};
use tokio::net::{TcpListener, TcpStream};

/// What the sending side generates.
#[derive(Clone, Copy)]
pub struct MirrorSend {
    pub mbps: u32,
    pub fps: u32,
    pub seconds: u64,
    pub keyframe_every: u32,
    /// The bitrate follows the network, as on the phone.
    pub follow_network: bool,
}

/// Frames the phone's encoder takes to heal a loss by intra-refresh
/// (`MirrorService.REFRESH_FRAMES`).
const REFRESH_FRAMES: u32 = 30;
/// A gap between pictures this long is a stutter; this long, a freeze.
const STUTTER_US: u64 = 50_000;
const FREEZE_US: u64 = 100_000;

pub async fn bench(
    identity_dir: &Path,
    listen: bool,
    to: Option<String>,
    port: u16,
    send: MirrorSend,
    config: Config,
    net: Option<&str>,
    reverse: bool,
) -> Result<()> {
    let _timer = FineTimer::new();
    if std::env::var_os("NUDGE_LOG").is_some() {
        nudge_core::logging::to_stderr();
    }
    let impairment = |text: &str| {
        Impairment::parse(text).with_context(|| format!("--net {text:?} not understood"))
    };
    if listen || to.is_some() {
        let config = Config {
            netsim: net.map(impairment).transpose()?,
            ..config
        };
        if net == Some("all") {
            bail!("--net all runs both sides here: leave out --listen and --to");
        }
        if listen {
            let tls = super::load_tls(identity_dir)?;
            let listener = TcpListener::bind(("0.0.0.0", port))
                .await
                .with_context(|| format!("couldn't listen on port {port}"))?;
            println!(
                "Waiting for a mirror-bench {} on port {port}...",
                if reverse { "receiver" } else { "sender" }
            );
            let (tcp, addr) = listener.accept().await?;
            tcp.set_nodelay(true)?;
            let (stream, _) = tls.accept(tcp).await.inspect_err(super::hint_trust)?;
            println!("Connected from {addr}");
            let session = Session::accept(stream, config).await?;
            if reverse {
                send_frames(session, send).await?.print();
            } else {
                receive(session, true).await?.print();
            }
            return Ok(());
        }
        let to = to.unwrap_or_default();
        let tls = super::load_tls(identity_dir)?;
        let addr = if to.contains(':') {
            to
        } else {
            format!("{to}:{port}")
        };
        let tcp = TcpStream::connect(&addr)
            .await
            .with_context(|| format!("couldn't connect to {addr}"))?;
        tcp.set_nodelay(true)?;
        let (stream, _) = tls.connect(tcp).await.inspect_err(super::hint_trust)?;
        let session = Session::open(stream, config).await?;
        if reverse {
            receive(session, true).await?.print();
        } else {
            send_frames(session, send).await?.print();
        }
        return Ok(());
    }

    // Both sides here.
    let names: Vec<&str> = match net {
        Some("all") => Impairment::PROFILES.to_vec(),
        Some(n) => vec![n],
        None => vec!["none"],
    };
    let mut rows = Vec::new();
    for name in names {
        let config = Config {
            netsim: Some(impairment(name)?),
            ..config.clone()
        };
        println!("\n##### network: {name} #####");
        let (sent, got) = local(send, config).await?;
        sent.print();
        got.print();
        rows.push((name.to_string(), sent, got));
    }
    println!("\n{}", table(&send, &rows));
    Ok(())
}

/// Both ends on this machine, with throwaway identities. Each side gets
/// `config`, so a simulated network impairs both directions.
async fn local(send: MirrorSend, config: Config) -> Result<(Sent, Received)> {
    let (a, b) = (Identity::generate()?, Identity::generate()?);
    let receiver_tls = Tls::new(&a, TrustedPeers::new([b.fingerprint()]))?;
    let sender_tls = Tls::new(&b, TrustedPeers::new([a.fingerprint()]))?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let receiver_config = config.clone();
    let receiving = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        tcp.set_nodelay(true)?;
        let (stream, _) = receiver_tls.accept(tcp).await?;
        receive(Session::accept(stream, receiver_config).await?, false).await
    });
    let tcp = TcpStream::connect(addr).await?;
    tcp.set_nodelay(true)?;
    let (stream, _) = sender_tls.connect(tcp).await?;
    // Only fragments coming in are dropped on purpose (--drop): not the
    // sender's requests.
    let sender_config = Config {
        drop_percent: 0.0,
        ..config
    };
    let sent = send_frames(Session::open(stream, sender_config).await?, send).await?;
    let mut got = receiving.await??;
    // Rates per minute over the whole run, not just from the first picture
    // shown to the last (a freeze at either end would shorten it).
    got.seconds = got.seconds.max(send.seconds as f64);
    Ok((sent, got))
}

/// The sender's side of a run.
struct Sent {
    stats: Stats,
    keyframes_asked: u64,
    /// Bitrate over the run: time-weighted mean, lowest, changes.
    mean_kbps: f64,
    min_kbps: u32,
    rate_changes: u32,
    /// Times it went down because of queuing, and of heavy loss.
    downs_delay: u32,
    downs_loss: u32,
}

impl Sent {
    fn print(&self) {
        let st = &self.stats.sent;
        println!(
            "Sent {} frames, {} packets ({:.1} MB); resent {} packets for {} NACKs; \
             dropped {} frames that waited too long; keyframes asked for: {}",
            st.frames,
            st.packets,
            st.bytes as f64 / 1e6,
            st.resent_packets,
            st.nacks_received,
            st.dropped_frames,
            self.keyframes_asked,
        );
        println!(
            "bitrate: mean {:.1} Mbit/s, lowest {:.1}, {} changes; down {} times for queuing, {} for lost fragments",
            self.mean_kbps / 1000.0,
            f64::from(self.min_kbps) / 1000.0,
            self.rate_changes,
            self.downs_delay,
            self.downs_loss,
        );
        print_netsim("toward the sender", &self.stats);
        print_paths(&self.stats);
    }
}

/// A small random generator for frame sizes (deterministic runs).
fn next_rand(state: &mut u64) -> f64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 11) as f64 / (1u64 << 53) as f64
}

async fn send_frames(mut session: Session, s: MirrorSend) -> Result<Sent> {
    let max_kbps = s.mbps.max(1) * 1000;
    let mut rate = RateControl::new(max_kbps, (max_kbps / 8).max(2_000));
    let mut kbps = rate.kbps();
    let fps = s.fps.max(1);
    println!(
        "Sending up to {} Mbit/s at {fps} fps for {} s ({}, intra-refresh{})",
        s.mbps,
        s.seconds,
        if s.follow_network { "following the network" } else { "fixed rate" },
        if s.keyframe_every > 0 {
            format!(", keyframes every {} frames", s.keyframe_every)
        } else {
            String::new()
        },
    );

    let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / fps as f64));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let total = s.seconds * fps as u64;
    let mut force_key = true; // the first frame
    let mut requested = 0u64;
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    let mut last_rate_check = 0u64;
    let (mut kbps_time, mut min_kbps, mut changes) = (0f64, kbps, 0u32);
    let (mut downs_delay, mut downs_loss) = (0u32, 0u32);
    let mut last = session.now_us();
    let start = last;
    for i in 0..total {
        tick.tick().await;
        while let Some(e) = session.try_event() {
            match e {
                Event::KeyframeRequested { .. } => {
                    force_key = true;
                    requested += 1;
                }
                Event::PathChanged(p) => println!("Path: {}", describe_path(p.as_ref())),
                Event::Closed => bail!("the receiver ended the session"),
                Event::Frame(_) => {}
            }
        }
        let now = session.now_us();
        kbps_time += f64::from(kbps) * (now - last) as f64;
        last = now;
        // As the phone: every ~200 ms.
        if s.follow_network && now - last_rate_check >= 200_000 {
            last_rate_check = now;
            let st = session.stats();
            if let Some(c) = rate.update(now, st.rtt_latest_us, st.clock_rtt_us, st.sent.nacks_received) {
                if c.kbps < kbps {
                    if c.queuing_us > 25_000 {
                        downs_delay += 1;
                    } else {
                        downs_loss += 1;
                    }
                }
                if std::env::var_os("NUDGE_BENCH_RATE").is_some() {
                    println!(
                        "rate {:.1} Mbit/s: queuing {} ms",
                        f64::from(c.kbps) / 1000.0,
                        c.queuing_us / 1000,
                    );
                }
                kbps = c.kbps;
                min_kbps = min_kbps.min(kbps);
                changes += 1;
            }
        }
        let periodic = s.keyframe_every > 0 && i % s.keyframe_every as u64 == 0;
        let key = periodic || std::mem::take(&mut force_key);
        // A busy picture at a constant bitrate: frames around the average,
        // keyframes several times bigger.
        let avg = f64::from(kbps) * 1000.0 / 8.0 / fps as f64;
        let size = if key { avg * 6.0 } else { avg * (0.6 + 0.8 * next_rand(&mut rng)) } as usize;
        session.send(OutFrame {
            stream: 0,
            data: vec![i as u8; size.max(100)],
            key,
            intra_refresh: true,
            capture_us: now,
        })?;
    }
    // Let the last resends go out.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stats = session.stats();
    session.close();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let span = (last - start).max(1) as f64;
    Ok(Sent {
        stats,
        keyframes_asked: requested,
        mean_kbps: kbps_time / span,
        min_kbps,
        rate_changes: changes,
        downs_delay,
        downs_loss,
    })
}

/// The receiver's side of a run: what a person watching would notice.
struct Received {
    stats: Stats,
    frames: u64,
    seconds: f64,
    /// Capture to arrival, µs, sorted.
    latency: Vec<u64>,
    /// Gaps between pictures above `STUTTER_US` / `FREEZE_US`, the longest,
    /// and time spent frozen (gaps above `FREEZE_US`), µs.
    stutters: u64,
    freezes: u64,
    longest_gap_us: u64,
    frozen_us: u64,
    /// Pictures shown after a lost frame until intra-refresh (or a
    /// keyframe) healed it.
    damaged: u64,
}

impl Received {
    fn p(&self, q: f64) -> f64 {
        if self.latency.is_empty() {
            return f64::NAN;
        }
        self.latency[((self.latency.len() - 1) as f64 * q).round() as usize] as f64 / 1000.0
    }

    fn per_minute(&self, n: u64) -> f64 {
        n as f64 / (self.seconds / 60.0).max(1e-9)
    }

    fn print(&self) {
        let r = &self.stats.received;
        println!("\n=== Received {} frames in {:.1} s ===", self.frames, self.seconds);
        println!(
            "delay (capture to arrival): p50 {:.1} ms, p95 {:.1} ms, p99 {:.1} ms, max {:.1} ms; swing p95-p50 {:.1} ms",
            self.p(0.5),
            self.p(0.95),
            self.p(0.99),
            self.p(1.0),
            self.p(0.95) - self.p(0.5),
        );
        println!(
            "smoothness: {} freezes (>{} ms, {:.1}/min, {:.1}% of the time frozen), {} stutters (>{} ms), longest gap {:.0} ms",
            self.freezes,
            FREEZE_US / 1000,
            self.per_minute(self.freezes),
            self.frozen_us as f64 / (self.seconds * 1e6).max(1.0) * 100.0,
            self.stutters,
            STUTTER_US / 1000,
            self.longest_gap_us as f64 / 1000.0,
        );
        println!(
            "glitches: {} frames given up, {} damaged pictures ({:.1}%)",
            r.given_up,
            self.damaged,
            self.damaged as f64 / self.frames.max(1) as f64 * 100.0,
        );
        println!(
            "loss recovery: {} NACKs for {} fragments; {} fragments resent in time ({} unused); \
             {} frames recovered; {} skipped for a keyframe; {} unusable; {} keyframe requests",
            r.nacks_sent,
            r.fragments_asked,
            r.fragments_recovered,
            r.resends_unused,
            r.frames_recovered,
            r.superseded,
            r.discarded,
            r.key_requests,
        );
        if self.stats.rejected_packets > 0 {
            println!(
                "{} packets rejected (failed decryption, replayed, or too far out of order)",
                self.stats.rejected_packets
            );
        }
        if self.stats.dropped_on_purpose > 0 {
            println!("{} fragments dropped on purpose (--drop)", self.stats.dropped_on_purpose);
        }
        print_netsim("toward the receiver", &self.stats);
        if let Some(rtt) = self.stats.clock_rtt_us {
            println!(
                "clock sync: best ping {:.2} ms (error at most half that)",
                rtt as f64 / 1000.0
            );
        }
        print_paths(&self.stats);
    }
}

async fn receive(mut session: Session, live: bool) -> Result<Received> {
    let mut latency: Vec<u64> = Vec::new();
    let mut window: Vec<u64> = Vec::new();
    let mut last_report = session.now_us();
    let mut first: Option<u64> = None;
    let mut last_shown: Option<u64> = None;
    let mut last_id: Option<u32> = None;
    let mut healing_left = 0u32;
    let (mut stutters, mut freezes, mut longest, mut frozen, mut damaged, mut frames) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    while let Some(e) = session.next_event().await {
        match e {
            Event::Frame(f) => {
                frames += 1;
                first.get_or_insert(f.received_us);
                if let Some(prev) = last_shown {
                    let gap = f.received_us.saturating_sub(prev);
                    longest = longest.max(gap);
                    if gap > STUTTER_US {
                        stutters += 1;
                    }
                    if gap > FREEZE_US {
                        freezes += 1;
                        frozen += gap;
                    }
                }
                last_shown = Some(f.received_us);
                // A frame skipped: the picture is damaged until intra-refresh
                // has passed over the whole screen, or a keyframe comes.
                if f.key {
                    healing_left = 0;
                } else if last_id.is_some_and(|l| f.id != l.wrapping_add(1)) {
                    healing_left = REFRESH_FRAMES;
                }
                last_id = Some(f.id);
                if healing_left > 0 {
                    damaged += 1;
                    healing_left -= 1;
                }
                if let Some(captured) = session.to_local_us(f.capture_us) {
                    let l = f.received_us.saturating_sub(captured);
                    latency.push(l);
                    window.push(l);
                }
            }
            Event::PathChanged(p) => println!("Path: {}", describe_path(p.as_ref())),
            Event::KeyframeRequested { .. } => {}
            Event::Closed => break,
        }
        let now = session.now_us();
        if live && now - last_report >= 2_000_000 && !window.is_empty() {
            let st = session.stats();
            println!(
                "{:5.1} fps | latency p50 {:5.1} ms, p95 {:5.1} ms | recovered {} given up {} | {}",
                window.len() as f64 / ((now - last_report) as f64 / 1e6),
                pct(&mut window, 0.5),
                pct(&mut window, 0.95),
                st.received.frames_recovered,
                st.received.given_up,
                describe_path(st.path.as_ref()),
            );
            window.clear();
            last_report = now;
        }
    }
    latency.sort_unstable();
    let seconds = match (first, last_shown) {
        (Some(a), Some(b)) => (b - a) as f64 / 1e6,
        _ => 0.0,
    };
    Ok(Received {
        stats: session.stats(),
        frames,
        seconds,
        latency,
        stutters,
        freezes,
        longest_gap_us: longest,
        frozen_us: frozen,
        damaged,
    })
}

/// One line per network, Markdown, for `docs/BENCHMARKS.md`.
fn table(send: &MirrorSend, rows: &[(String, Sent, Received)]) -> String {
    let mut t = format!(
        "mirror-bench, {} s per network, up to {} Mbit/s at {} fps, {}\n\n\
         | network | delay p50 / p95 / p99 / max (ms) | freezes /min | frozen | longest gap (ms) | stutters /min | damaged | given up | bitrate mean / low (Mbit/s) |\n\
         |---|---|---|---|---|---|---|---|---|\n",
        send.seconds,
        send.mbps,
        send.fps,
        if send.follow_network { "following the network" } else { "fixed rate" },
    );
    for (name, s, r) in rows {
        t += &format!(
            "| {name} | {:.1} / {:.1} / {:.1} / {:.0} | {:.1} | {:.1}% | {:.0} | {:.1} | {:.1}% | {} | {:.1} / {:.1} |\n",
            r.p(0.5),
            r.p(0.95),
            r.p(0.99),
            r.p(1.0),
            r.per_minute(r.freezes),
            r.frozen_us as f64 / (r.seconds * 1e6).max(1.0) * 100.0,
            r.longest_gap_us as f64 / 1000.0,
            r.per_minute(r.stutters),
            r.damaged as f64 / r.frames.max(1) as f64 * 100.0,
            r.stats.received.given_up,
            s.mean_kbps / 1000.0,
            f64::from(s.min_kbps) / 1000.0,
        );
    }
    t
}

fn print_netsim(direction: &str, st: &Stats) {
    if let Some(n) = st.netsim
        && n.packets > 0
        && (n.lost + n.queue_full + n.stalls) > 0
    {
        println!(
            "simulated network {direction}: {} packets, {} lost ({:.1}%), {} dropped by a full queue, {} stalls",
            n.packets,
            n.lost,
            n.lost as f64 / n.packets as f64 * 100.0,
            n.queue_full,
            n.stalls,
        );
    }
}

fn print_paths(st: &Stats) {
    for (p, alive) in &st.paths {
        let using = st.path.is_some_and(|c| c.remote == p.remote);
        println!(
            "  path {:<22} {:<8} rtt {:5.2} ms{}{}",
            p.remote.to_string(),
            p.kind.name(),
            p.rtt_us as f64 / 1000.0,
            if *alive { "" } else { "  (dead)" },
            if using { "  <- in use" } else { "" },
        );
    }
}

fn describe_path(p: Option<&nudge_core::realtime::PathInfo>) -> String {
    match p {
        Some(p) => format!(
            "{} via {} (rtt {:.2} ms)",
            p.remote,
            p.kind.name(),
            p.rtt_us as f64 / 1000.0
        ),
        None => "none".into(),
    }
}

fn pct(v: &mut [u64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_unstable();
    v[((v.len() - 1) as f64 * p).round() as usize] as f64 / 1000.0
}

/// 1 ms timers while benchmarking, as the Windows app does while mirroring
/// (Windows otherwise wakes sleeping threads every ~16 ms). `NUDGE_COARSE_TIMER=1`
/// leaves the default, to compare.
struct FineTimer(bool);

#[cfg(windows)]
#[allow(unsafe_code)]
mod winmm {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn timeBeginPeriod(period: u32) -> u32;
        fn timeEndPeriod(period: u32) -> u32;
    }
    pub fn set(fine: bool) {
        // SAFETY: no pointers; each end matches a begin.
        unsafe {
            if fine {
                timeBeginPeriod(1);
            } else {
                timeEndPeriod(1);
            }
        }
    }
}

#[cfg(not(windows))]
mod winmm {
    pub fn set(_fine: bool) {}
}

impl FineTimer {
    fn new() -> Self {
        let on = std::env::var_os("NUDGE_COARSE_TIMER").is_none();
        if on {
            winmm::set(true);
        }
        Self(on)
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        if self.0 {
            winmm::set(false);
        }
    }
}
