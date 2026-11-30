//! A quick look at the path to a paired device, for the app's connection
//! panel: which path it takes, its round trip, and the speeds measured on
//! each path before. Nothing here changes how transfers choose a path.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;

use super::{Node, REQUEST_TIMEOUT, Shared, connect_any, connect_one};
use crate::identity::Fingerprint;
use crate::link::{self, LinkKind};
use crate::protocol::Status;
use crate::{Error, Result};

/// Round trips timed per check. Each is a status exchange on a connection
/// of its own (the same small request devices use to say they're here).
/// Enough that one Wi-Fi hiccup can't move the median or the spread much.
pub const SAMPLES: usize = 15;

/// Between samples. Short, so the phone's Wi-Fi doesn't doze between them
/// (power save adds 50-200 ms to the first packet after a pause, which a
/// running mirror session or transfer never sees); the samples still
/// span ~0.5 s, so one hiccup can't hit them all.
const SAMPLE_GAP: Duration = Duration::from_millis(15);

/// What [`Node::check_link`] found.
#[derive(Debug, Clone)]
pub struct LinkCheck {
    /// The path the device answered on.
    pub kind: LinkKind,
    /// Its address on that path.
    pub addr: IpAddr,
    /// Request-to-reply times, fastest first. Each includes a little work
    /// on both ends, so it's a slight overestimate of the network's share.
    pub round_trips: Vec<Duration>,
    /// Bytes per second measured on each path to this device before (big
    /// transfers only), fastest path first.
    pub measured: Vec<(LinkKind, f64)>,
    /// What a transfer over `kind` is expected to reach: measured, or else
    /// a modest guess.
    pub expected: f64,
}

impl LinkCheck {
    pub fn median(&self) -> Duration {
        self.round_trips[self.round_trips.len() / 2]
    }

    /// How much the round trip wanders: the 90th percentile minus the
    /// 10th, so a single outlier doesn't decide it.
    pub fn jitter(&self) -> Duration {
        let n = self.round_trips.len();
        self.round_trips[(n * 9 / 10).min(n - 1)] - self.round_trips[n / 10]
    }
}

impl Node {
    /// Time a few round trips to a paired device and say which path it's
    /// on. Takes well under a second on a working network.
    pub async fn check_link(&self, peer: &Fingerprint) -> Result<LinkCheck> {
        let shared = &self.shared;
        if !shared.trusted.contains(peer) {
            return Err(Error::Unreachable);
        }
        // The first connection finds the best address that answers; the
        // rest go straight there. Its round trip isn't counted: it wakes
        // the other device's radio (and ours) from power save, which
        // made each check's numbers jump.
        let first = connect_any(&shared.tls, &shared.addrs_of(peer), *peer).await?;
        let addr = first.get_ref().0.peer_addr().map_err(Error::Io)?;
        let warm_up = shared.timed_status(first, *peer).await?;
        let mut round_trips = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            tokio::time::sleep(SAMPLE_GAP).await;
            let Ok(stream) = connect_one(shared.tls.clone(), addr, *peer).await else {
                continue;
            };
            if let Ok(rtt) = shared.timed_status(stream, *peer).await {
                round_trips.push(rtt);
            }
        }
        if round_trips.is_empty() {
            round_trips.push(warm_up);
        }
        round_trips.sort();

        let kind = shared.path_kind(peer, addr);
        let mut measured: Vec<(LinkKind, f64)> = [
            LinkKind::Usb,
            LinkKind::Wired,
            LinkKind::Hotspot,
            LinkKind::Wifi,
        ]
        .into_iter()
        .filter_map(|k| shared.speeds.measured(peer, k).map(|s| (k, s)))
        .collect();
        measured.sort_by(|a, b| b.1.total_cmp(&a.1));
        Ok(LinkCheck {
            kind,
            addr: addr.ip(),
            round_trips,
            measured,
            expected: shared.speeds.expected(peer, kind),
        })
    }
}

impl Shared {
    /// One status exchange on `stream`, timed from request to reply.
    async fn timed_status(&self, mut stream: super::Conn, peer: Fingerprint) -> Result<Duration> {
        let mine = Status {
            auto_accepts_you: self.auto_accepts(&peer),
            cable_unused: self.cable_unused.load(Ordering::Relaxed),
        };
        let start = Instant::now();
        mine.write_to(&mut stream).await?;
        let theirs = tokio::time::timeout(REQUEST_TIMEOUT, Status::read_reply(&mut stream))
            .await
            .map_err(|_| Error::Unreachable)??;
        let rtt = start.elapsed();
        self.record_remote_status(peer, theirs);
        self.mark_reached(peer);
        let _ = stream.shutdown().await;
        Ok(rtt)
    }

    fn path_kind(&self, peer: &Fingerprint, addr: SocketAddr) -> LinkKind {
        let extra = self.state().extra.get(peer).cloned().unwrap_or_default();
        self.kind_toward(peer, &link::local_nets(), addr.ip(), &extra)
            .unwrap_or(LinkKind::Other)
    }
}
