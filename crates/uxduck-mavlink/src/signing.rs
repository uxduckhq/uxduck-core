//! MAVLink 2 message signing (ADR-0004 G3, G4): a frame signed with a
//! link's 32-byte secret key, and what a received frame's signature says.
//!
//! A signature is 13 bytes after the checksum: a link id, a 48-bit
//! timestamp in 10 µs units since 2015-01-01 UTC, and the first 6 bytes of
//! SHA-256 over the key, the header, the payload, the checksum, the link id
//! and the timestamp. The signed flag is in the header, which the checksum
//! covers, so signing changes the checksum too.

use sha2::{Digest, Sha256};

use crate::framing::{STX_V2, frame_len};

/// A signing key.
pub type Key = [u8; 32];

/// The signature's length after the checksum.
pub const SIGNATURE_LEN: usize = 13;

/// `MAVLINK_IFLAG_SIGNED` in a MAVLink 2 header's incompatibility flags.
const SIGNED: u8 = 0x01;

/// 2015-01-01 00:00:00 UTC, MAVLink's signing epoch, in Unix microseconds.
const EPOCH_US: u64 = 1_420_070_400_000_000;

/// The key a passphrase stands for: its SHA-256, as Mission Planner,
/// MAVProxy and QGroundControl 5.1 make it.
#[must_use]
pub fn key_from_passphrase(passphrase: &str) -> Key {
    Sha256::digest(passphrase.as_bytes()).into()
}

/// A key written as 64 hexadecimal digits, in either case.
#[must_use]
pub fn key_from_hex(hex: &str) -> Option<Key> {
    let hex = hex.trim();
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}

/// Bytes as lowercase hexadecimal digits.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 0x0f)]])
        .map(char::from)
        .collect()
}

/// What tells keys apart without showing them: the first 8 hexadecimal
/// digits of the key's SHA-256.
#[must_use]
pub fn fingerprint(key: &Key) -> String {
    to_hex(&Sha256::digest(key)[..4])
}

/// A signing timestamp for a Unix time in microseconds.
#[must_use]
pub fn timestamp(unix_us: u64) -> u64 {
    unix_us.saturating_sub(EPOCH_US) / 10
}

/// Timestamps that only go up, as a receiver requires of each stream: the
/// clock's, or one past the last when the clock has not moved on.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    last: u64,
}

impl Clock {
    pub fn next(&mut self, unix_us: u64) -> u64 {
        self.last = timestamp(unix_us).max(self.last + 1);
        self.last
    }
}

/// A whole unsigned MAVLink 2 frame, signed. `None` for a MAVLink 1 frame,
/// one already signed, or bytes that are not one whole frame.
#[must_use]
pub fn sign(frame: &[u8], key: &Key, link_id: u8, timestamp: u64) -> Option<Vec<u8>> {
    if *frame.first()? != STX_V2 || frame_len(frame)? != frame.len() || frame[2] & SIGNED != 0 {
        return None;
    }
    let mut signed = Vec::with_capacity(frame.len() + SIGNATURE_LEN);
    signed.extend_from_slice(frame);
    signed[2] |= SIGNED;
    // X.25 is linear: the checksum with the flag set is the old one changed
    // by the checksum, from zero, of the one bit that differs. So no
    // message's CRC_EXTRA is needed, and every dialect's frames sign.
    let end = signed.len() - 2;
    let mut change = vec![0u8; end];
    change[1] = SIGNED;
    let checksum =
        u16::from_le_bytes([signed[end], signed[end + 1]]) ^ crate::custom::x25(0, &change);
    signed[end..].copy_from_slice(&checksum.to_le_bytes());
    signed.push(link_id);
    signed.extend_from_slice(&timestamp.to_le_bytes()[..6]);
    let value = digest(key, &signed);
    signed.extend_from_slice(&value[..6]);
    Some(signed)
}

/// What a received frame's signature says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Unsigned,
    /// Signed with the key it was checked against.
    ThisKey,
    /// Signed, with another key or with none to check against.
    OtherKey,
}

/// What a whole MAVLink 2 frame's signature says, checked against `key`.
/// `None` for a MAVLink 1 frame, which has no signature.
#[must_use]
pub fn check(frame: &[u8], key: Option<&Key>) -> Option<Seen> {
    if *frame.first()? != STX_V2 {
        return None;
    }
    if frame.get(2)? & SIGNED == 0 {
        return Some(Seen::Unsigned);
    }
    let Some(key) = key else {
        return Some(Seen::OtherKey);
    };
    let split = frame.len().checked_sub(6)?;
    let value = digest(key, &frame[..split]);
    Some(if value[..6] == frame[split..] {
        Seen::ThisKey
    } else {
        Seen::OtherKey
    })
}

/// SHA-256 over the key and a signed frame up to its signature's value.
fn digest(key: &Key, signed: &[u8]) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(key);
    sha.update(signed);
    sha.finalize().into()
}

#[cfg(test)]
mod tests {
    use mavio::protocol::{SecretKey, V2};
    use mavio::utils::MavSha256;
    use mavio::{Frame, Receiver, io::StdIoReader};

    use super::*;
    use crate::framing::Check;
    use crate::sim;

    const KEY: Key = [7; 32];

    fn read(bytes: &[u8]) -> Frame<V2> {
        Receiver::new::<V2>(StdIoReader::new(bytes)).recv().unwrap()
    }

    #[test]
    fn a_signed_frame_has_a_valid_checksum_and_mavios_signature() {
        let frame = sim::heartbeat_frame(255, 190, 9);
        let stamp = timestamp(1_762_300_000_000_000);
        let signed = sign(&frame, &KEY, 3, stamp).unwrap();
        assert_eq!(signed.len(), frame.len() + SIGNATURE_LEN);
        assert_eq!(frame_len(&signed), Some(signed.len()));
        assert_eq!(crate::decode::check(&signed), Check::Valid);
        let read = read(&signed);
        assert!(read.is_signed());
        assert_eq!(read.link_id(), Some(3));
        assert_eq!(read.timestamp().unwrap().as_raw_u64(), stamp);
        assert!(
            read.validate_signature(&mut MavSha256::default(), &SecretKey::from(KEY))
                .is_ok()
        );
        assert!(
            read.validate_signature(&mut MavSha256::default(), &SecretKey::from([8; 32]))
                .is_err()
        );
    }

    #[test]
    fn only_whole_unsigned_mavlink_2_frames_are_signed() {
        let frame = sim::heartbeat_frame(255, 190, 9);
        let signed = sign(&frame, &KEY, 0, 1).unwrap();
        assert_eq!(sign(&signed, &KEY, 0, 2), None);
        assert_eq!(sign(&frame[..frame.len() - 1], &KEY, 0, 1), None);
        let mut v1 = frame.clone();
        v1[0] = crate::framing::STX_V1;
        assert_eq!(sign(&v1, &KEY, 0, 1), None);
    }

    #[test]
    fn a_frame_says_whether_it_is_signed_and_with_which_key() {
        let frame = sim::heartbeat_frame(1, 1, 0);
        let signed = sign(&frame, &KEY, 0, 42).unwrap();
        assert_eq!(check(&frame, Some(&KEY)), Some(Seen::Unsigned));
        assert_eq!(check(&signed, Some(&KEY)), Some(Seen::ThisKey));
        assert_eq!(check(&signed, Some(&[8; 32])), Some(Seen::OtherKey));
        assert_eq!(check(&signed, None), Some(Seen::OtherKey));
        let mut forged = signed.clone();
        let last = forged.len() - 1;
        forged[last] ^= 1;
        assert_eq!(check(&forged, Some(&KEY)), Some(Seen::OtherKey));
    }

    #[test]
    fn keys_come_from_hex_or_a_passphrase() {
        let hex = to_hex(&KEY);
        assert_eq!(hex.len(), 64);
        assert_eq!(key_from_hex(&hex), Some(KEY));
        assert_eq!(key_from_hex(&hex.to_uppercase()), Some(KEY));
        assert_eq!(key_from_hex(&hex[..62]), None);
        assert_eq!(key_from_hex(&format!("{}zz", &hex[..62])), None);
        // MAVProxy's signing setup: the SHA-256 of the passphrase.
        assert_eq!(
            to_hex(&key_from_passphrase("abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(fingerprint(&KEY).len(), 8);
        assert_ne!(fingerprint(&KEY), fingerprint(&[8; 32]));
    }

    #[test]
    fn timestamps_count_from_2015_and_only_go_up() {
        assert_eq!(timestamp(EPOCH_US + 1_000_000), 100_000);
        assert_eq!(timestamp(0), 0);
        let mut clock = Clock::default();
        let a = clock.next(EPOCH_US + 1_000_000);
        let b = clock.next(EPOCH_US + 1_000_000);
        let c = clock.next(EPOCH_US);
        assert!(a < b && b < c);
    }
}
