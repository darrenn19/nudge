//! Error type shared by the whole core.

use crate::identity::Fingerprint;

/// Anything that can go wrong in a transfer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(std::io::Error),

    #[error("TLS error: {0}")]
    Tls(#[from] rustls::Error),

    #[error("the other device ({0}) is not trusted")]
    UntrustedPeer(Fingerprint),

    #[error("the other device doesn't trust this one yet")]
    NotTrustedByPeer,

    #[error("couldn't create device identity: {0}")]
    Identity(String),

    #[error("not a valid device fingerprint: {0:?}")]
    BadFingerprint(String),

    #[error("protocol error: {0}")]
    Protocol(&'static str),

    #[error("peer speaks protocol v{peer}, this build speaks v{ours}")]
    Version { peer: u16, ours: u16 },

    #[error("invalid file name: {0:?}")]
    BadFileName(String),

    #[error("the receiver rejected the transfer")]
    Rejected,

    #[error("data corrupted: chunk {chunk} failed its BLAKE3 check")]
    ChunkMismatch { chunk: u64 },

    #[error("connection closed early: received {got} of {expected} bytes")]
    Truncated { got: u64, expected: u64 },

    #[error("not a valid pairing code: {0}")]
    BadPairingCode(String),

    #[error("the other device didn't accept the pairing code (it may have expired)")]
    PairingRejected,

    #[error(
        "no device nearby is showing that code (if this Wi-Fi hides devices from each other, scan the QR code instead)"
    )]
    NoDeviceWithCode,

    #[error("that code isn't right (check the 6 digits on the other device)")]
    WrongPairingCode,

    #[error("the other device declined to pair")]
    PairingDeclined,

    #[error("couldn't reach the other device")]
    Unreachable,

    #[error("they declined")]
    Declined,

    /// The user on this device said no to files that were arriving.
    #[error("you declined")]
    YouDeclined,

    #[error("no answer")]
    NoAnswer,

    /// The user on this device stopped it.
    #[error("cancelled")]
    Cancelled,

    /// The other device's user stopped it.
    #[error("they cancelled")]
    CancelledThere,

    #[error("the browser page was closed")]
    BrowserGone,

    #[error("the browser stopped downloading")]
    BrowserStalled,

    #[error("sharing was stopped")]
    WebShareStopped,

    #[error("couldn't share with browsers: {0}")]
    WebShare(String),

    #[error("device discovery failed: {0}")]
    Discovery(String),

    #[error("the other device is locked: unlock it to share its screen")]
    PeerLocked,

    /// This device is locked, so its screen isn't shared.
    #[error("unlock this device to share its screen")]
    ScreenLocked,

    #[error("the other device is already being asked about screen sharing")]
    MirrorBusy,

    #[error("the other device needs an update for this")]
    PeerOutdated,

    /// Checked before a file starts arriving here.
    #[error("not enough space: needs {}, {} free", crate::space::human(*needed), crate::space::human(*free))]
    NoSpace { needed: u64, free: u64 },

    /// The receiver said it hasn't room for the file.
    #[error("not enough space on the other device: needs {}, {} free", crate::space::human(*needed), crate::space::human(*free))]
    NoSpaceThere { needed: u64, free: u64 },
}

impl Error {
    /// What to show people: no jargon, and what to do where there's
    /// something to do. `Display` stays technical, for the log. Messages
    /// the UI matches on ("cancelled", "they declined"...) are unchanged.
    pub fn for_people(&self) -> String {
        use std::io::ErrorKind as K;
        match self {
            Self::Io(e) => match e.kind() {
                K::StorageFull | K::QuotaExceeded => "Not enough space to save it",
                _ if is_disk_full(e) => "Not enough space to save it",
                K::PermissionDenied => "Nudge isn't allowed to open or save this file",
                K::NotFound => "The file was moved or deleted",
                K::ReadOnlyFilesystem => "Can't save here: the drive is read-only",
                K::ConnectionRefused
                | K::HostUnreachable
                | K::NetworkUnreachable
                | K::AddrNotAvailable => "Couldn't reach the other device",
                K::NetworkDown => "No network: check Wi-Fi",
                K::TimedOut => "The other device stopped answering",
                K::ConnectionReset
                | K::ConnectionAborted
                | K::BrokenPipe
                | K::UnexpectedEof
                | K::NotConnected => "Connection lost: send again to carry on where it stopped",
                _ => "Something went wrong reading or saving the file",
            }
            .to_owned(),
            Self::Tls(_) | Self::Protocol(_) => {
                "Connection lost: send again to carry on where it stopped".to_owned()
            }
            Self::Truncated { got, expected } if *expected > 0 => format!(
                "Connection lost at {}%: send again to carry on from there",
                got * 100 / expected
            ),
            Self::Truncated { .. } => {
                "Connection lost: send again to carry on where it stopped".to_owned()
            }
            Self::ChunkMismatch { .. } => {
                "It arrived damaged and wasn't kept: send it again".to_owned()
            }
            Self::UntrustedPeer(_) => "Not paired with that device: pair it first".to_owned(),
            Self::NotTrustedByPeer => {
                "The other device has forgotten this one: pair again".to_owned()
            }
            Self::Version { peer, ours } if peer < ours => {
                "The other device needs an update of Nudge".to_owned()
            }
            Self::Version { .. } => "Update Nudge on this device to reach it".to_owned(),
            Self::BadFileName(_) => "The file's name can't be used here".to_owned(),
            Self::Rejected => "The other device couldn't take it".to_owned(),
            Self::Unreachable => {
                "Couldn't reach the other device: is it on, with Nudge running?".to_owned()
            }
            Self::NoSpace { needed, free } => format!(
                "Not enough space: needs {}, only {} free",
                crate::space::human(*needed),
                crate::space::human(*free)
            ),
            Self::NoSpaceThere { needed, free } => format!(
                "Not enough space on the other device: needs {}, only {} free",
                crate::space::human(*needed),
                crate::space::human(*free)
            ),
            Self::Identity(_) | Self::BadFingerprint(_) | Self::Discovery(_) => {
                "Something went wrong: restarting Nudge may help".to_owned()
            }
            _ => self.to_string(),
        }
    }
}

/// "Disk full" that std doesn't classify as `StorageFull` on every target.
fn is_disk_full(e: &std::io::Error) -> bool {
    // Windows ERROR_HANDLE_DISK_FULL (39) and ERROR_DISK_FULL (112); ENOSPC (28).
    match e.raw_os_error() {
        Some(code) if cfg!(windows) => code == 39 || code == 112,
        Some(code) => code == 28,
        None => false,
    }
}

impl From<std::io::Error> for Error {
    /// Pairing failures arrive as I/O errors from the TLS stream; surface them
    /// as their own variants.
    fn from(e: std::io::Error) -> Self {
        crate::tls::classify_io_error(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
