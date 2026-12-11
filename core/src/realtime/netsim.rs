//! A simulated bad network, for benchmarks and tests: what Wi-Fi does to
//! packets, applied to the datagrams a session receives.
//!
//! - **Loss in bursts** (Gilbert-Elliott): Wi-Fi rarely loses one packet
//!   alone; interference loses several in a row.
//! - **A bottleneck:** packets queue at `rate_mbps` (the air time the
//!   network gives us), and are dropped when the queue holds more than
//!   `queue_ms` (the router's buffer).
//! - **Delay and jitter:** a fixed one-way delay plus a random extra
//!   (exponential, so mostly small, sometimes large). Order is kept, as on
//!   Wi-Fi, where a late packet (retries) holds up the ones behind it.
//! - **Stalls:** now and then the link carries nothing for `stall_ms`
//!   (a mesh router's backhaul, a channel scan, power save), then delivers
//!   what queued up meanwhile.
//!
//! Each side impairs what it receives, so set it on both to impair both
//! directions (`nudge mirror-bench` does). In the app, `NUDGE_MIRROR_NETSIM`
//! sets it for a real session (on the side that runs with it): a profile
//! name, or `key=value` pairs, e.g. `poor` or `loss=2,burst=4,rate=20`.
//!
//! Deterministic for a given seed, so runs can be compared.

use std::collections::VecDeque;
use std::net::SocketAddr;

/// How bad the network is. All zero: a perfect one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Impairment {
    /// Packets lost, % on average.
    pub loss_percent: f64,
    /// Mean packets lost in a row (1: each loss alone).
    pub burst: f64,
    /// One-way delay added to every packet, ms.
    pub delay_ms: f64,
    /// Mean random extra delay, ms.
    pub jitter_ms: f64,
    /// Bottleneck rate, Mbit/s (0: none).
    pub rate_mbps: f64,
    /// Most the bottleneck's queue holds, ms of sending at `rate_mbps`.
    pub queue_ms: f64,
    /// Mean time between stalls, s (0: none).
    pub stall_every_s: f64,
    /// How long each stall lasts, ms.
    pub stall_ms: f64,
    pub seed: u64,
}

impl Impairment {
    pub const NONE: Self = Self {
        loss_percent: 0.0,
        burst: 1.0,
        delay_ms: 0.0,
        jitter_ms: 0.0,
        rate_mbps: 0.0,
        queue_ms: 150.0,
        stall_every_s: 0.0,
        stall_ms: 0.0,
        seed: 1,
    };

    /// The named networks benchmarks are run against, best first.
    pub const PROFILES: [&'static str; 4] = ["good", "medium", "poor", "bad"];

    /// A named network:
    /// - `good`: a quiet 5 GHz network near the router.
    /// - `medium`: a busy home network (neighbours, a mesh hop).
    /// - `poor`: far from the router, or a crowded 2.4 GHz channel.
    /// - `bad`: about as bad as Wi-Fi gets while still working.
    pub fn profile(name: &str) -> Option<Self> {
        let p = match name {
            "none" => Self::NONE,
            "good" => Self {
                loss_percent: 0.1,
                delay_ms: 2.0,
                jitter_ms: 1.0,
                ..Self::NONE
            },
            "medium" => Self {
                loss_percent: 1.0,
                burst: 3.0,
                delay_ms: 3.0,
                jitter_ms: 4.0,
                rate_mbps: 40.0,
                stall_every_s: 5.0,
                stall_ms: 60.0,
                ..Self::NONE
            },
            "poor" => Self {
                loss_percent: 3.0,
                burst: 4.0,
                delay_ms: 5.0,
                jitter_ms: 10.0,
                rate_mbps: 15.0,
                stall_every_s: 3.0,
                stall_ms: 150.0,
                ..Self::NONE
            },
            "bad" => Self {
                loss_percent: 6.0,
                burst: 6.0,
                delay_ms: 8.0,
                jitter_ms: 20.0,
                rate_mbps: 8.0,
                stall_every_s: 2.0,
                stall_ms: 300.0,
                ..Self::NONE
            },
            _ => return None,
        };
        Some(p)
    }

    /// From text: a profile name, then optional `key=value` changes, comma
    /// separated (`poor,loss=5` or `loss=2,burst=4`). Keys: loss, burst,
    /// delay, jitter, rate, queue, stall-every, stall, seed.
    pub fn parse(text: &str) -> Option<Self> {
        let mut out = Self::NONE;
        for (i, part) in text
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .enumerate()
        {
            let Some((key, value)) = part.split_once('=') else {
                if i > 0 {
                    return None;
                }
                out = Self::profile(part)?;
                continue;
            };
            let v: f64 = value.trim().parse().ok()?;
            match key.trim() {
                "loss" => out.loss_percent = v,
                "burst" => out.burst = v.max(1.0),
                "delay" => out.delay_ms = v,
                "jitter" => out.jitter_ms = v,
                "rate" => out.rate_mbps = v,
                "queue" => out.queue_ms = v,
                "stall-every" => out.stall_every_s = v,
                "stall" => out.stall_ms = v,
                "seed" => out.seed = v as u64,
                _ => return None,
            }
        }
        Some(out)
    }

    /// `NUDGE_MIRROR_NETSIM`, if set (and makes sense).
    pub fn from_env() -> Option<Self> {
        let text = std::env::var("NUDGE_MIRROR_NETSIM").ok()?;
        let parsed = Self::parse(&text);
        if parsed.is_none() {
            log::warn!("NUDGE_MIRROR_NETSIM={text:?} not understood; ignored");
        }
        parsed.filter(|p| !p.is_none())
    }

    pub fn is_none(&self) -> bool {
        self.loss_percent <= 0.0
            && self.delay_ms <= 0.0
            && self.jitter_ms <= 0.0
            && self.rate_mbps <= 0.0
            && (self.stall_every_s <= 0.0 || self.stall_ms <= 0.0)
    }
}

/// What the simulated network did, for reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetSimStats {
    pub packets: u64,
    /// Lost to (bursty) loss.
    pub lost: u64,
    /// Dropped because the bottleneck's queue was full.
    pub queue_full: u64,
    pub stalls: u64,
}

/// The simulator for one direction: packets in as they arrive, out when
/// the simulated network would have delivered them.
pub(super) struct NetSim {
    cfg: Impairment,
    rng: u64,
    /// In a loss burst.
    bad: bool,
    /// When the bottleneck is free to send the next packet, µs.
    link_free: u64,
    /// The current or next stall: start, end (µs).
    stall: Option<(u64, u64)>,
    /// When the last packet came out: order is kept.
    last_out: u64,
    queue: VecDeque<(u64, SocketAddr, Vec<u8>)>,
    pub stats: NetSimStats,
}

impl NetSim {
    pub fn new(cfg: Impairment, side: u64) -> Self {
        let mut s = Self {
            cfg,
            // Never zero (xorshift), different per side.
            rng: (cfg.seed ^ side.wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1,
            bad: false,
            link_free: 0,
            stall: None,
            last_out: 0,
            queue: VecDeque::new(),
            stats: NetSimStats::default(),
        };
        for _ in 0..8 {
            s.next_u64();
        }
        s
    }

    fn next_u64(&mut self) -> u64 {
        let x = &mut self.rng;
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        *x
    }

    /// Uniform in (0, 1].
    fn uniform(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 1.0) / (1u64 << 53) as f64
    }

    /// Exponential with this mean, capped at 6 times it.
    fn exponential(&mut self, mean: f64) -> f64 {
        (-self.uniform().ln() * mean).min(mean * 6.0)
    }

    fn lost(&mut self) -> bool {
        let loss = self.cfg.loss_percent / 100.0;
        if loss <= 0.0 {
            return false;
        }
        // Leave a burst with 1/burst per packet; enter one so that the
        // share of packets lost is `loss` on average.
        let leave = 1.0 / self.cfg.burst.max(1.0);
        let enter = (loss * leave / (1.0 - loss).max(1e-6)).min(1.0);
        let u = self.uniform();
        self.bad = if self.bad { u >= leave } else { u < enter };
        self.bad
    }

    /// The stall covering `t`, if any (scheduling the next ones as time passes).
    fn stalled_until(&mut self, t: u64) -> Option<u64> {
        if self.cfg.stall_every_s <= 0.0 || self.cfg.stall_ms <= 0.0 {
            return None;
        }
        let length = (self.cfg.stall_ms * 1000.0) as u64;
        loop {
            let (start, end) = match self.stall {
                Some(s) => s,
                None => {
                    let gap = self.exponential(self.cfg.stall_every_s * 1e6) as u64;
                    let start = t + gap;
                    self.stall = Some((start, start + length));
                    continue;
                }
            };
            if t < start {
                return None;
            }
            if t < end {
                return Some(end);
            }
            // That one is over: the next after it.
            let gap = self.exponential(self.cfg.stall_every_s * 1e6) as u64;
            self.stall = Some((end + gap, end + gap + length));
            self.stats.stalls += 1;
        }
    }

    /// A packet arrived at `now` (µs).
    pub fn arrive(&mut self, now: u64, from: SocketAddr, data: Vec<u8>) {
        self.stats.packets += 1;
        if self.lost() {
            self.stats.lost += 1;
            return;
        }
        let mut t = now;
        if self.cfg.rate_mbps > 0.0 {
            let start = self.link_free.max(now);
            if (start - now) as f64 > self.cfg.queue_ms * 1000.0 {
                self.stats.queue_full += 1;
                return;
            }
            // Bytes on the air: the datagram plus IP and UDP headers.
            let air_us = ((data.len() + 28) as f64 * 8.0 / self.cfg.rate_mbps) as u64;
            t = start + air_us;
            self.link_free = t;
        }
        if let Some(end) = self.stalled_until(t) {
            // Held until the link comes back, then sent at the link's rate.
            t = end;
            self.link_free = self.link_free.max(end);
        }
        let extra = if self.cfg.jitter_ms > 0.0 {
            self.exponential(self.cfg.jitter_ms * 1000.0)
        } else {
            0.0
        };
        let out = (t + (self.cfg.delay_ms * 1000.0 + extra) as u64).max(self.last_out);
        self.last_out = out;
        self.queue.push_back((out, from, data));
    }

    /// The next packet due by `now`.
    pub fn take_due(&mut self, now: u64) -> Option<(SocketAddr, Vec<u8>)> {
        if self.queue.front().is_some_and(|(at, _, _)| *at <= now) {
            self.queue.pop_front().map(|(_, from, data)| (from, data))
        } else {
            None
        }
    }

    /// When the next packet is due.
    pub fn next_at(&self) -> Option<u64> {
        self.queue.front().map(|(at, _, _)| *at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr() -> SocketAddr {
        "10.0.0.1:1".parse().unwrap()
    }

    /// Feeds `n` packets of `size` bytes every `gap` µs; returns (sent at, out at) per delivered packet.
    fn run(cfg: Impairment, n: u64, size: usize, gap: u64) -> (NetSim, Vec<(u64, u64)>) {
        let mut sim = NetSim::new(cfg, 0);
        let mut out = Vec::new();
        let mut now = 0;
        for i in 0..n {
            now = i * gap;
            sim.arrive(
                now,
                addr(),
                i.to_be_bytes()
                    .iter()
                    .copied()
                    .chain(std::iter::repeat_n(0, size - 8))
                    .collect(),
            );
            while let Some((_, d)) = sim.take_due(now) {
                out.push((u64::from_be_bytes(d[..8].try_into().unwrap()) * gap, now));
            }
        }
        while let Some(t) = sim.next_at() {
            now = now.max(t);
            while let Some((_, d)) = sim.take_due(now) {
                out.push((u64::from_be_bytes(d[..8].try_into().unwrap()) * gap, now));
            }
        }
        (sim, out)
    }

    #[test]
    fn a_perfect_network_changes_nothing() {
        let (sim, out) = run(Impairment::NONE, 1000, 1200, 100);
        assert_eq!(out.len(), 1000);
        assert!(out.iter().all(|(a, b)| a == b));
        assert_eq!(sim.stats.lost, 0);
    }

    #[test]
    fn loss_comes_in_bursts_at_the_asked_rate() {
        let cfg = Impairment {
            loss_percent: 5.0,
            burst: 5.0,
            ..Impairment::NONE
        };
        let (sim, out) = run(cfg, 200_000, 100, 10);
        let lost = sim.stats.lost as f64 / 200_000.0 * 100.0;
        assert!((lost - 5.0).abs() < 0.5, "{lost}%");
        // Runs of losses average about `burst`.
        let mut runs = 0;
        let mut prev = None;
        for &(sent, _) in &out {
            if let Some(p) = prev
                && sent - p > 10
            {
                runs += 1;
            }
            prev = Some(sent);
        }
        let mean = sim.stats.lost as f64 / runs as f64;
        assert!((mean - 5.0).abs() < 0.75, "mean burst {mean}");
    }

    #[test]
    fn the_bottleneck_queues_then_drops() {
        // 1250-byte packets every 100 µs = ~100 Mbit/s into a 10 Mbit/s link.
        let cfg = Impairment {
            rate_mbps: 10.0,
            queue_ms: 50.0,
            ..Impairment::NONE
        };
        let (sim, out) = run(cfg, 10_000, 1222, 100);
        // Delivered at about the link's rate, the rest dropped.
        let span = out.last().unwrap().1 - out[0].1;
        let mbps = out.len() as f64 * 1250.0 * 8.0 / span as f64;
        assert!((mbps - 10.0).abs() < 0.5, "{mbps} Mbit/s");
        assert!(sim.stats.queue_full > 8_000);
        // Delay never above the queue's limit (plus one packet).
        assert!(out.iter().all(|(a, b)| b - a <= 51_000));
    }

    #[test]
    fn stalls_hold_packets_then_let_them_through() {
        let cfg = Impairment {
            stall_every_s: 0.5,
            stall_ms: 100.0,
            ..Impairment::NONE
        };
        let (sim, out) = run(cfg, 50_000, 100, 100); // 5 s
        assert_eq!(out.len(), 50_000, "nothing lost");
        assert!(sim.stats.stalls >= 5, "{} stalls", sim.stats.stalls);
        let worst = out.iter().map(|(a, b)| b - a).max().unwrap();
        assert!((99_000..=100_000).contains(&worst), "{worst}");
    }

    #[test]
    fn delay_and_jitter_keep_order() {
        let cfg = Impairment {
            delay_ms: 5.0,
            jitter_ms: 3.0,
            ..Impairment::NONE
        };
        let (_, out) = run(cfg, 10_000, 100, 500);
        assert!(out.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 <= w[1].1));
        assert!(out.iter().all(|(a, b)| b - a >= 5_000));
        let mean = out.iter().map(|(a, b)| (b - a) as f64).sum::<f64>() / out.len() as f64;
        // Above delay + jitter: a late packet holds up the ones behind it.
        assert!(mean > 7_000.0 && mean < 16_000.0, "{mean}");
    }

    #[test]
    fn parses_profiles_and_changes() {
        assert_eq!(Impairment::parse("poor"), Impairment::profile("poor"));
        let p = Impairment::parse("poor, loss=5").unwrap();
        assert_eq!(p.loss_percent, 5.0);
        assert_eq!(p.rate_mbps, 15.0);
        let q = Impairment::parse("loss=2,burst=4").unwrap();
        assert_eq!((q.loss_percent, q.burst, q.rate_mbps), (2.0, 4.0, 0.0));
        assert!(Impairment::parse("nope").is_none());
        assert!(Impairment::parse("loss=2,poor").is_none());
        assert!(Impairment::parse("none").unwrap().is_none());
    }
}
