//! QR-code pairing.
//!
//! One device shows a code holding its fingerprint, addresses and a one-time
//! secret. The other scans it, connects over TLS (trusting exactly the
//! fingerprint from the code), and sends a `PairRequest` whose proof is a
//! keyed hash of both fingerprints under the secret. The code's owner checks
//! the proof and, if it matches, trusts the scanner. Each side then stores
//! the other in its trusted list, and later connections need no prompt.
//!
//! A code works once and expires after `CODE_LIFETIME`.
//!
//! The same screen shows a six-digit code to type in on the other device
//! instead (`new_digits`). The typing device tries every Nudge device
//! nearby; with each it runs SPAKE2 keyed by the digits over the TLS
//! connection, then both prove they got the same key (`digits_confirm`,
//! bound to both fingerprints). Someone listening, or posing as either
//! device, learns nothing about the digits and gets one guess per attempt;
//! the code stops working after `DIGIT_TRIES` wrong ones. A match only
//! asks: the code's owner confirms "Pair with <name>?".

use std::fmt::Write as _;
use std::net::IpAddr;
use std::time::Duration;

use spake2::{Ed25519Group, Identity as SpakeId, Password, Spake2};

use crate::identity::{Fingerprint, clean_name};
use crate::{Error, Result};

/// How long a pairing code stays valid.
pub const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// Length of the one-time secret in a pairing code.
pub const SECRET_LEN: usize = 16;

const SCHEME: &str = "nudge:pair?";
const CODE_VERSION: &str = "1";
const PROOF_CONTEXT: &str = "nudge pairing proof v1";

/// What a pairing QR code carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    pub fingerprint: Fingerprint,
    pub secret: [u8; SECRET_LEN],
    pub device_name: String,
    /// Addresses the code's owner can be reached at.
    pub addrs: Vec<IpAddr>,
    pub port: u16,
}

impl PairingCode {
    /// A fresh code with a random secret.
    pub fn new(fingerprint: Fingerprint, device_name: &str, addrs: Vec<IpAddr>, port: u16) -> Self {
        Self {
            fingerprint,
            secret: random_bytes(),
            device_name: clean_name(device_name),
            addrs,
            port,
        }
    }

    /// Text for the QR code, e.g.
    /// `nudge:pair?v=1&fp=<64 hex>&s=<32 hex>&n=Work%20laptop&a=192.168.1.20&p=47800`.
    pub fn to_uri(&self) -> String {
        let addrs: Vec<String> = self.addrs.iter().map(ToString::to_string).collect();
        format!(
            "{SCHEME}v={CODE_VERSION}&fp={}&s={}&n={}&a={}&p={}",
            self.fingerprint,
            hex(&self.secret),
            percent_encode(&self.device_name),
            percent_encode(&addrs.join(",")),
            self.port
        )
    }

    /// Read a scanned code. Unknown fields are ignored so later versions can
    /// add some.
    pub fn parse(uri: &str) -> Result<Self> {
        let bad = |why: &str| Error::BadPairingCode(why.to_owned());
        let query = uri
            .trim()
            .strip_prefix(SCHEME)
            .ok_or_else(|| bad("not a Nudge pairing code"))?;

        let (mut version, mut fp, mut secret, mut name, mut addrs, mut port) =
            (None, None, None, String::new(), Vec::new(), None);
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = percent_decode(value).ok_or_else(|| bad("bad escape"))?;
            match key {
                "v" => version = Some(value),
                "fp" => fp = Some(value.parse::<Fingerprint>()?),
                "s" => secret = Some(unhex::<SECRET_LEN>(&value).ok_or_else(|| bad("bad secret"))?),
                "n" => name = clean_name(&value),
                "a" => {
                    addrs = value
                        .split(',')
                        .filter(|a| !a.is_empty())
                        .map(|a| a.parse().map_err(|_| bad("bad address")))
                        .collect::<Result<_>>()?;
                }
                "p" => port = Some(value.parse().map_err(|_| bad("bad port"))?),
                _ => {}
            }
        }
        if version.as_deref() != Some(CODE_VERSION) {
            return Err(bad("made by a different version of Nudge"));
        }
        Ok(Self {
            fingerprint: fp.ok_or_else(|| bad("missing fingerprint"))?,
            secret: secret.ok_or_else(|| bad("missing secret"))?,
            device_name: name,
            addrs,
            port: port.ok_or_else(|| bad("missing port"))?,
        })
    }
}

/// Proof that the scanner (`client`) read the code shown by `server`.
/// Binding both fingerprints means a proof can't be replayed by, or for,
/// another device.
pub fn proof(secret: &[u8; SECRET_LEN], client: &Fingerprint, server: &Fingerprint) -> [u8; 32] {
    let key = blake3::derive_key(PROOF_CONTEXT, secret);
    let mut hasher = blake3::Hasher::new_keyed(&key);
    hasher.update(client.as_bytes());
    hasher.update(server.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Constant-time check of a proof received from `client`.
pub fn verify(
    secret: &[u8; SECRET_LEN],
    client: &Fingerprint,
    server: &Fingerprint,
    received: &[u8; 32],
) -> bool {
    // blake3::Hash compares in constant time.
    blake3::Hash::from_bytes(proof(secret, client, server)) == blake3::Hash::from_bytes(*received)
}

/// The six digits two devices show while pairing without a QR code. Both
/// compute it from the two fingerprints the TLS handshake proved, so if
/// someone sat in the middle, the screens would show different codes.
pub fn compare_code(a: &Fingerprint, b: &Fingerprint) -> String {
    let (lo, hi) = if a.as_bytes() <= b.as_bytes() {
        (a, b)
    } else {
        (b, a)
    };
    let mut hasher = blake3::Hasher::new_derive_key("nudge pairing compare code v1");
    hasher.update(lo.as_bytes());
    hasher.update(hi.as_bytes());
    let bytes = hasher.finalize();
    let n = u32::from_be_bytes(bytes.as_bytes()[..4].try_into().expect("4 bytes")) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// Digits in a typed pairing code.
pub const DIGITS: usize = 6;

/// Wrong attempts a typed code allows before it stops working.
pub const DIGIT_TRIES: u8 = 5;

/// Length of a SPAKE2 message on the wire.
pub const SPAKE_MSG_LEN: usize = 33;

/// A fresh six-digit code, e.g. "042917".
pub fn new_digits() -> String {
    // Below the largest multiple of a million, so every code is as likely.
    const LIMIT: u32 = u32::MAX - u32::MAX % 1_000_000;
    loop {
        let n = u32::from_be_bytes(random_bytes());
        if n < LIMIT {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

/// The six digits in what was typed ("042 917", "042-917"), or `None`.
pub fn clean_digits(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if !typed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-'))
    {
        return None;
    }
    let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
    (digits.len() == DIGITS).then_some(digits)
}

/// One side of the key exchange for a typed code.
pub struct DigitsExchange(Spake2<Ed25519Group>);

impl DigitsExchange {
    /// Start, as the device the code was typed into (`typer`) or the one
    /// showing it. Returns the message to send.
    pub fn start(digits: &str, typer: bool) -> (Self, [u8; SPAKE_MSG_LEN]) {
        let (pw, a, b) = (
            Password::new(digits.as_bytes()),
            SpakeId::new(b"nudge typed code: typer"),
            SpakeId::new(b"nudge typed code: shower"),
        );
        let (state, msg) = if typer {
            Spake2::<Ed25519Group>::start_a(&pw, &a, &b)
        } else {
            Spake2::<Ed25519Group>::start_b(&pw, &a, &b)
        };
        let msg: [u8; SPAKE_MSG_LEN] = msg.try_into().expect("SPAKE2 messages are 33 bytes");
        (Self(state), msg)
    }

    /// The shared key, given the other side's message. Equal on both sides
    /// only if both used the same digits; `None` for a malformed message.
    pub fn finish(self, theirs: &[u8; SPAKE_MSG_LEN]) -> Option<[u8; 32]> {
        let key = self.0.finish(theirs).ok()?;
        Some(blake3::derive_key("nudge typed code key v1", &key))
    }
}

/// Proof of the shared key, from the code's owner (`from_shower`) or the
/// typer, bound to both devices.
pub fn digits_confirm(
    key: &[u8; 32],
    from_shower: bool,
    typer: &Fingerprint,
    shower: &Fingerprint,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(if from_shower { b"shower" } else { b"typer!" });
    hasher.update(typer.as_bytes());
    hasher.update(shower.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Constant-time comparison of two confirmations.
pub fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    blake3::Hash::from_bytes(*a) == blake3::Hash::from_bytes(*b)
}

/// Cryptographically secure random bytes from the TLS provider.
pub(crate) fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut out)
        .expect("system random source failed");
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Escape everything except unreserved URI characters.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b',' | b':') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Identity;

    fn fp() -> Fingerprint {
        Identity::generate().unwrap().fingerprint()
    }

    #[test]
    fn compare_code_is_symmetric() {
        let a = Fingerprint::from_bytes([1; 32]);
        let b = Fingerprint::from_bytes([2; 32]);
        let code = compare_code(&a, &b);
        assert_eq!(code, compare_code(&b, &a));
        assert_eq!(code.len(), 7);
        assert_ne!(code, compare_code(&a, &Fingerprint::from_bytes([3; 32])));
    }

    #[test]
    fn code_round_trips() {
        let code = PairingCode::new(
            fp(),
            "Darren’s PC & more",
            vec!["192.168.1.20".parse().unwrap(), "fe80::1".parse().unwrap()],
            47_800,
        );
        let uri = code.to_uri();
        assert!(uri.starts_with("nudge:pair?v=1&fp="));
        assert!(!uri.contains(' '));
        assert_eq!(PairingCode::parse(&uri).unwrap(), code);
    }

    #[test]
    fn codes_are_unique() {
        let fp = fp();
        let a = PairingCode::new(fp, "x", vec![], 1);
        let b = PairingCode::new(fp, "x", vec![], 1);
        assert_ne!(a.secret, b.secret);
    }

    #[test]
    fn rejects_bad_codes() {
        let good = PairingCode::new(fp(), "pc", vec![], 47_800).to_uri();
        assert!(PairingCode::parse("https://example.com").is_err());
        assert!(PairingCode::parse(&good.replace("v=1", "v=9")).is_err());
        assert!(PairingCode::parse(&good.replace("&p=47800", "")).is_err());
        assert!(PairingCode::parse(&good.replace("s=", "s=zz")).is_err());
        // Unknown fields are fine.
        assert!(PairingCode::parse(&format!("{good}&future=1")).is_ok());
    }

    #[test]
    fn digits_look_right() {
        for _ in 0..100 {
            let d = new_digits();
            assert_eq!(d.len(), 6);
            assert_eq!(clean_digits(&d), Some(d));
        }
        assert_eq!(clean_digits(" 042 917 "), Some("042917".into()));
        assert_eq!(clean_digits("042-917"), Some("042917".into()));
        assert_eq!(clean_digits("04291"), None);
        assert_eq!(clean_digits("0429178"), None);
        assert_eq!(clean_digits("nudge:pair?v=1"), None);
    }

    #[test]
    fn digits_exchange_agrees_only_on_the_same_code() {
        let (typer, shower) = (fp(), fp());
        let run = |typed: &str, shown: &str| {
            let (t, t_msg) = DigitsExchange::start(typed, true);
            let (s, s_msg) = DigitsExchange::start(shown, false);
            let (tk, sk) = (t.finish(&s_msg).unwrap(), s.finish(&t_msg).unwrap());
            (
                same(
                    &digits_confirm(&tk, true, &typer, &shower),
                    &digits_confirm(&sk, true, &typer, &shower),
                ),
                same(
                    &digits_confirm(&tk, false, &typer, &shower),
                    &digits_confirm(&sk, false, &typer, &shower),
                ),
            )
        };
        assert_eq!(run("123456", "123456"), (true, true));
        assert_eq!(run("123456", "123457"), (false, false));
        // Each side's proof differs, so one can't be echoed back as the other.
        let key = [7u8; 32];
        assert!(!same(
            &digits_confirm(&key, true, &typer, &shower),
            &digits_confirm(&key, false, &typer, &shower)
        ));
    }

    #[test]
    fn proof_binds_both_devices() {
        let secret = random_bytes();
        let (client, server, other) = (fp(), fp(), fp());
        let p = proof(&secret, &client, &server);
        assert!(verify(&secret, &client, &server, &p));
        assert!(!verify(&secret, &other, &server, &p));
        assert!(!verify(&secret, &client, &other, &p));
        assert!(!verify(&random_bytes(), &client, &server, &p));
    }
}
