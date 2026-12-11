//! Video priority on Wi-Fi (QoS marking).
//!
//! Wi-Fi has four queues per device (WMM: voice, video, best effort,
//! background); packets in the video queue wait less for the air than
//! ordinary traffic (downloads, streaming, updates). The queue is chosen
//! from the DSCP field of the IP header, so the real-time channel marks its
//! packets CS5 (DSCP 40), which maps to the video queue (RFC 8325). Routers
//! that honour it (most home ones do, by default) prioritise the hop to the
//! other device too.
//!
//! - **Android, Linux, macOS:** `IP_TOS` on the socket.
//! - **Windows:** ignores `IP_TOS` from apps; marking goes through qWAVE
//!   (`QOSAddSocketToFlow`, traffic type audio/video = DSCP 40), per
//!   destination for an unconnected UDP socket. No admin rights needed.
//!
//! On by default; `NUDGE_MIRROR_QOS=0` turns it off (to compare). Logs
//! "realtime: QoS ..." once per session, saying whether it took.

use std::net::SocketAddr;

/// CS5: Wi-Fi's video queue (AC_VI).
pub const DSCP: u8 = 40;

/// Whether marking is on: `NUDGE_MIRROR_QOS` unset or anything but "0".
pub fn wanted() -> bool {
    std::env::var("NUDGE_MIRROR_QOS").map_or(true, |v| v != "0")
}

/// Marks a socket (where the system marks per socket).
pub(super) fn mark_socket(socket: &socket2::Socket) {
    #[cfg(not(windows))]
    {
        let tos = u32::from(DSCP) << 2;
        match socket.set_tos_v4(tos) {
            Ok(()) => log::info!(
                "realtime: QoS on (DSCP {DSCP}, read back {:?})",
                socket.tos_v4().map(|t| t >> 2)
            ),
            Err(e) => log::warn!("realtime: QoS marking refused: {e}"),
        }
    }
    #[cfg(windows)]
    let _ = socket;
}

/// Per-destination marking (Windows); nothing elsewhere.
#[derive(Default)]
pub(super) struct Flows {
    #[cfg(windows)]
    win: Option<win::Flows>,
    #[cfg(windows)]
    failed: bool,
}

impl Flows {
    /// Before sending to `to` on `socket`.
    #[cfg(windows)]
    pub fn before_send(&mut self, socket: &tokio::net::UdpSocket, to: SocketAddr) {
        use std::os::windows::io::AsRawSocket;
        if self.failed {
            return;
        }
        if self.win.is_none() {
            match win::Flows::new() {
                Some(f) => self.win = Some(f),
                None => {
                    self.failed = true;
                    log::warn!("realtime: QoS unavailable (qWAVE didn't start)");
                    return;
                }
            }
        }
        if let Some(f) = self.win.as_mut() {
            f.add(socket.as_raw_socket(), to);
        }
    }

    #[cfg(not(windows))]
    pub fn before_send(&mut self, _socket: &tokio::net::UdpSocket, _to: SocketAddr) {}
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::net::{IpAddr, SocketAddr};

    #[repr(C)]
    struct QosVersion {
        major: u16,
        minor: u16,
    }

    /// SOCKADDR_IN.
    #[repr(C)]
    struct SockaddrIn {
        family: u16,
        port: u16, // network order
        addr: [u8; 4],
        zero: [u8; 8],
    }

    /// QOS_PACKET_PRIORITY.
    #[repr(C)]
    #[derive(Default)]
    struct PacketPriority {
        conformant_dscp: u32,
        nonconformant_dscp: u32,
        conformant_l2: u32,
        nonconformant_l2: u32,
    }

    const QOS_TRAFFIC_TYPE_AUDIO_VIDEO: i32 = 3;
    const QOS_NON_ADAPTIVE_FLOW: u32 = 2;
    const QOS_QUERY_PACKET_PRIORITY: i32 = 1;
    const AF_INET: u16 = 2;

    #[link(name = "qwave")]
    unsafe extern "system" {
        fn QOSCreateHandle(version: *const QosVersion, handle: *mut *mut c_void) -> i32;
        fn QOSCloseHandle(handle: *mut c_void) -> i32;
        fn QOSAddSocketToFlow(
            handle: *mut c_void,
            socket: usize,
            dest: *const SockaddrIn,
            traffic_type: i32,
            flags: u32,
            flow_id: *mut u32,
        ) -> i32;
        fn QOSQueryFlow(
            handle: *mut c_void,
            flow_id: u32,
            operation: i32,
            size: *mut u32,
            buffer: *mut c_void,
            flags: u32,
            overlapped: *mut c_void,
        ) -> i32;
    }

    pub(super) struct Flows {
        handle: *mut c_void,
        added: HashSet<SocketAddr>,
        logged: bool,
    }

    // SAFETY: the handle is only used from the session's task, through
    // `&mut self`; qWAVE handles aren't tied to a thread.
    unsafe impl Send for Flows {}

    impl Flows {
        pub(super) fn new() -> Option<Self> {
            let version = QosVersion { major: 1, minor: 0 };
            let mut handle = std::ptr::null_mut();
            // SAFETY: both pointers are valid for the call.
            let ok = unsafe { QOSCreateHandle(&version, &mut handle) };
            (ok != 0 && !handle.is_null()).then_some(Self {
                handle,
                added: HashSet::new(),
                logged: false,
            })
        }

        pub(super) fn add(&mut self, socket: u64, to: SocketAddr) {
            if self.added.contains(&to) {
                return;
            }
            // Tried once per destination, whatever the outcome.
            self.added.insert(to);
            let IpAddr::V4(ip) = to.ip() else { return };
            let dest = SockaddrIn {
                family: AF_INET,
                port: to.port().to_be(),
                addr: ip.octets(),
                zero: [0; 8],
            };
            let mut flow = 0u32;
            // SAFETY: the handle is open, `dest` and `flow` outlive the call,
            // and `socket` is the session's open UDP socket.
            let ok = unsafe {
                QOSAddSocketToFlow(
                    self.handle,
                    socket as usize,
                    &dest,
                    QOS_TRAFFIC_TYPE_AUDIO_VIDEO,
                    QOS_NON_ADAPTIVE_FLOW,
                    &mut flow,
                )
            };
            if ok == 0 {
                log::warn!(
                    "realtime: QoS flow to {to} refused ({})",
                    std::io::Error::last_os_error()
                );
                return;
            }
            if !self.logged {
                self.logged = true;
                let mut p = PacketPriority::default();
                let mut size = std::mem::size_of::<PacketPriority>() as u32;
                // SAFETY: `p` is a QOS_PACKET_PRIORITY of `size` bytes.
                let ok = unsafe {
                    QOSQueryFlow(
                        self.handle,
                        flow,
                        QOS_QUERY_PACKET_PRIORITY,
                        &mut size,
                        (&mut p as *mut PacketPriority).cast(),
                        0,
                        std::ptr::null_mut(),
                    )
                };
                if ok != 0 {
                    log::info!(
                        "realtime: QoS on (to {to}: DSCP {}, 802.1p {})",
                        p.conformant_dscp,
                        p.conformant_l2
                    );
                } else {
                    log::info!(
                        "realtime: QoS flow added to {to} (priority not readable: {})",
                        std::io::Error::last_os_error()
                    );
                }
            }
        }
    }

    impl Drop for Flows {
        fn drop(&mut self) {
            // SAFETY: opened in `new`, closed once (closing removes the flows).
            unsafe { QOSCloseHandle(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    /// Marks a flow to a real device and logs what the system applied:
    /// `NUDGE_QOS_DEST=192.168.1.20:9 cargo test qos_marks -- --ignored --nocapture`.
    /// (The system's own addresses have no route out, so qWAVE refuses them.)
    #[tokio::test]
    #[ignore]
    async fn qos_marks_a_flow_to_another_device() {
        crate::logging::to_stderr();
        let to: std::net::SocketAddr = std::env::var("NUDGE_QOS_DEST")
            .expect("NUDGE_QOS_DEST=ip:port")
            .parse()
            .unwrap();
        let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
        s.bind(&std::net::SocketAddr::from(([0, 0, 0, 0], 0)).into())
            .unwrap();
        super::mark_socket(&s);
        s.set_nonblocking(true).unwrap();
        let socket = tokio::net::UdpSocket::from_std(s.into()).unwrap();
        let mut flows = super::Flows::default();
        flows.before_send(&socket, to);
        socket.send_to(b"nudge qos test", to).await.unwrap();
    }
}
