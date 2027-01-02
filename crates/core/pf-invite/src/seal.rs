//! What the host and the device tell each other through the invite server, and the keys it is
//! sealed with.
//!
//! Every key comes from the invite's code ([`Keys::code`]), which only the link carries whole:
//! the server knows its first half, the id. [`Keys`] seals and
//! opens the two plaintexts, [`Knock`] and [`Answer`], with ChaCha20-Poly1305 and a fresh random
//! nonce each time. The associated data binds the version, the message type, the invite and the
//! knock, so a sealed part opens only where it was meant to go. A forwarded message keeps the
//! type of the one it forwards.
//!
//! Inside a plaintext a string is a length byte and its UTF-8, a list is a count byte and its
//! entries, and an optional field is a 0 or 1 byte before it.

use std::net::SocketAddr;

use chacha20poly1305::aead::{Aead, Generate, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};

use crate::{hmac, put_addr, put_addrs, Addrs, InviteId, Reader, ANSWER, KNOCK, VERSION};

const MAX_NAME: usize = 64;
const MAX_PLATFORM: usize = 16;
const MAX_LOCAL: usize = 4;

/// What a device tells the host with every knock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Knock {
    /// The fingerprint of the one certificate the device dials with.
    pub fingerprint: [u8; 32],
    /// Sealed up to 64 bytes; the rest is cut.
    pub name: String,
    /// Sealed up to 16 bytes; the rest is cut.
    pub platform: String,
    /// The addresses the server told the device it is seen at. A knock that shares none with the
    /// forwarded message's addresses is a replay from elsewhere: drop it.
    pub seen_at: Addrs,
    /// Local addresses. The first four are sealed.
    pub local: Vec<SocketAddr>,
    /// [`Keys::rejoin_proof`] of the token from an earlier [`Answer::Go`]. Never the token: a
    /// link can come from anyone, and whoever made it opens this knock.
    pub rejoin_proof: Option<[u8; 16]>,
}

/// Where a knock stands, as the host tells the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The operator has not decided.
    Waiting,
    /// Approved: both ends punch now.
    Go {
        /// Sealed up to 64 bytes; the rest is cut.
        host_name: String,
        /// The addresses the server told the host it is seen at.
        seen_at: Addrs,
        /// Local addresses. The first four are sealed.
        local: Vec<SocketAddr>,
        /// Lets this device join again without the operator.
        rejoin: [u8; 16],
    },
    Denied(Denial),
}

/// Why a knock is denied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denial {
    /// The operator declined.
    Declined = 1,
    /// The invite has ended.
    Ended = 2,
    /// Too many devices are waiting.
    TooMany = 3,
}

/// The keys of one invite.
pub struct Keys {
    pub invite_id: InviteId,
    prk: [u8; 32],
    knock: [u8; 32],
    answer: [u8; 32],
}

impl Keys {
    /// The code of the invite that `token` opens: its id, then `secret`, ten random bytes that
    /// the server never sees. The invite's link shows it ([`crate::link_code`]).
    pub fn code(token: &[u8; 16], secret: &[u8; 10]) -> [u8; 20] {
        let id = crate::invite_id(token);
        std::array::from_fn(|i| if i < 10 { id[i] } else { secret[i - 10] })
    }

    pub fn new(code: &[u8; 20]) -> Self {
        let prk = hmac(b"punktfunk invite v2", &[code]);
        Keys {
            invite_id: std::array::from_fn(|i| code[i]),
            knock: expand(&prk, b"knock", &[]),
            answer: expand(&prk, b"answer", &[]),
            prk,
        }
    }

    /// The tag in the punch packets of this knock, in both directions.
    pub fn punch_tag(&self, knock_id: &[u8; 16]) -> [u8; 8] {
        expand(&self.prk, b"punch", knock_id)
    }

    /// Proves that the device `fingerprint` holds the rejoin `token` and knocks from `seen_at`,
    /// the addresses its [`Knock`] carries. Another invite, device or address makes another
    /// proof, so a copied one shows nothing from elsewhere. The server the device asked names
    /// that address: whoever runs one can name their own.
    pub fn rejoin_proof(
        &self,
        token: &[u8; 16],
        fingerprint: &[u8; 32],
        seen_at: &Addrs,
    ) -> [u8; 16] {
        let mut from = Vec::new();
        put_addrs(&mut from, seen_at);
        let parts = [
            &b"pf-invite rejoin"[..],
            &self.invite_id,
            fingerprint,
            &from,
        ];
        let mac = hmac(token, &parts);
        std::array::from_fn(|i| mac[i])
    }

    /// The `sealed` part of a Knock message.
    pub fn seal_knock(&self, knock_id: &[u8; 16], knock: &Knock) -> Vec<u8> {
        seal(&self.knock, &self.aad(KNOCK, knock_id), &knock.encode())
    }

    /// `None` when it was sealed with other keys or for another knock, or is no knock.
    pub fn open_knock(&self, knock_id: &[u8; 16], sealed: &[u8]) -> Option<Knock> {
        Knock::decode(&open(&self.knock, &self.aad(KNOCK, knock_id), sealed)?)
    }

    /// The `sealed` part of an Answer message.
    pub fn seal_answer(&self, knock_id: &[u8; 16], answer: &Answer) -> Vec<u8> {
        seal(&self.answer, &self.aad(ANSWER, knock_id), &answer.encode())
    }

    /// `None` when it was sealed with other keys or for another knock, or is no answer.
    pub fn open_answer(&self, knock_id: &[u8; 16], sealed: &[u8]) -> Option<Answer> {
        Answer::decode(&open(&self.answer, &self.aad(ANSWER, knock_id), sealed)?)
    }

    fn aad(&self, kind: u8, knock_id: &[u8; 16]) -> Vec<u8> {
        [&[VERSION, kind][..], &self.invite_id, knock_id].concat()
    }
}

/// The nonce of a `sealed` part. Every sealing makes a new one, so a nonce that comes twice is a
/// copy.
pub fn nonce(sealed: &[u8]) -> Option<[u8; 12]> {
    sealed.first_chunk().copied()
}

/// HKDF-Expand (RFC 5869) with SHA-256, one block, so `N` is at most 32.
fn expand<const N: usize>(prk: &[u8; 32], label: &[u8], context: &[u8]) -> [u8; N] {
    const { assert!(N <= 32) };
    let block = hmac(prk, &[label, context, &[1]]);
    std::array::from_fn(|i| block[i])
}

fn seal(key: &[u8; 32], aad: &[u8], msg: &[u8]) -> Vec<u8> {
    let nonce = <[u8; 12]>::generate();
    let ciphertext = ChaCha20Poly1305::new(key.into())
        .encrypt((&nonce).into(), Payload { msg, aad })
        .expect("a plaintext of a few hundred bytes seals");
    [&nonce[..], &ciphertext].concat()
}

fn open(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, msg) = sealed.split_first_chunk::<12>()?;
    ChaCha20Poly1305::new(key.into())
        .decrypt(nonce.into(), Payload { msg, aad })
        .ok()
}

impl Knock {
    fn encode(&self) -> Vec<u8> {
        let mut out = self.fingerprint.to_vec();
        put_text(&mut out, &self.name, MAX_NAME);
        put_text(&mut out, &self.platform, MAX_PLATFORM);
        put_addrs(&mut out, &self.seen_at);
        put_local(&mut out, &self.local);
        put_option(&mut out, self.rejoin_proof.as_ref());
        out
    }

    fn decode(plaintext: &[u8]) -> Option<Self> {
        let mut r = Reader(plaintext);
        let knock = Knock {
            fingerprint: r.array()?,
            name: r.text(MAX_NAME)?,
            platform: r.text(MAX_PLATFORM)?,
            seen_at: r.addrs()?,
            local: r.local()?,
            rejoin_proof: r.option()?,
        };
        r.0.is_empty().then_some(knock)
    }
}

impl Answer {
    fn encode(&self) -> Vec<u8> {
        match self {
            Answer::Waiting => vec![1],
            Answer::Go {
                host_name,
                seen_at,
                local,
                rejoin,
            } => {
                let mut out = vec![2];
                put_text(&mut out, host_name, MAX_NAME);
                put_addrs(&mut out, seen_at);
                put_local(&mut out, local);
                out.extend(rejoin);
                out
            }
            Answer::Denied(denial) => vec![3, *denial as u8],
        }
    }

    fn decode(plaintext: &[u8]) -> Option<Self> {
        let mut r = Reader(plaintext);
        let answer = match r.byte()? {
            1 => Answer::Waiting,
            2 => Answer::Go {
                host_name: r.text(MAX_NAME)?,
                seen_at: r.addrs()?,
                local: r.local()?,
                rejoin: r.array()?,
            },
            3 => Answer::Denied(match r.byte()? {
                1 => Denial::Declined,
                2 => Denial::Ended,
                3 => Denial::TooMany,
                _ => return None,
            }),
            _ => return None,
        };
        r.0.is_empty().then_some(answer)
    }
}

/// Cuts at a character boundary at or below `max` bytes.
fn put_text(out: &mut Vec<u8>, text: &str, max: usize) {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    out.push(text.len() as u8);
    out.extend(text.as_bytes());
}

fn put_local(out: &mut Vec<u8>, local: &[SocketAddr]) {
    let local = &local[..local.len().min(MAX_LOCAL)];
    out.push(local.len() as u8);
    for addr in local {
        put_addr(out, *addr);
    }
}

fn put_option<const N: usize>(out: &mut Vec<u8>, value: Option<&[u8; N]>) {
    out.push(u8::from(value.is_some()));
    out.extend(value.into_iter().flatten());
}

impl Reader<'_> {
    fn text(&mut self, max: usize) -> Option<String> {
        let len = usize::from(self.byte()?);
        let text = (len <= max).then(|| self.bytes(len))??;
        Some(std::str::from_utf8(text).ok()?.to_owned())
    }

    fn local(&mut self) -> Option<Vec<SocketAddr>> {
        let count = usize::from(self.byte()?);
        (count <= MAX_LOCAL).then(|| (0..count).map(|_| self.addr()).collect())?
    }

    /// The outer `None` is malformed, the inner one an absent field.
    fn option<const N: usize>(&mut self) -> Option<Option<[u8; N]>> {
        match self.byte()? {
            0 => Some(None),
            1 => self.array().map(Some),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_SEALED;

    /// `Keys::code(&[0x70; 16], …)` of the secret 00443214c74254b635cf.
    const CODE: [u8; 20] = [
        0x85, 0xff, 0x55, 0x2c, 0x7f, 0x1f, 0xbc, 0xd8, 0xa4, 0xa3, 0x00, 0x44, 0x32, 0x14, 0xc7,
        0x42, 0x54, 0xb6, 0x35, 0xcf,
    ];
    const ID: [u8; 16] = [0x4b; 16];

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn addrs() -> Addrs {
        Addrs {
            v4: Some("203.0.113.7:9770".parse().unwrap()),
            v6: Some("[2001:db8::9]:9771".parse().unwrap()),
        }
    }

    /// Every field present and as long as it may be.
    fn largest_knock() -> Knock {
        Knock {
            fingerprint: [1; 32],
            name: "n".repeat(MAX_NAME),
            platform: "p".repeat(MAX_PLATFORM),
            seen_at: addrs(),
            local: vec!["[fd00::1]:9770".parse().unwrap(); MAX_LOCAL],
            rejoin_proof: Some([3; 16]),
        }
    }

    fn largest_go() -> Answer {
        Answer::Go {
            host_name: "h".repeat(MAX_NAME),
            seen_at: addrs(),
            local: vec!["[fd00::1]:9770".parse().unwrap(); MAX_LOCAL],
            rejoin: [3; 16],
        }
    }

    #[test]
    fn a_code_fixes_the_id_and_every_key() {
        let secret = *CODE.last_chunk().unwrap();
        assert_eq!(Keys::code(&[0x70; 16], &secret), CODE);
        let keys = Keys::new(&CODE);
        assert_eq!(hex(&keys.invite_id), "85ff552c7f1fbcd8a4a3");
        assert_eq!(
            hex(&keys.knock),
            "461d0f48b07b92500e553c34cb21ef812444a428f5b01afd77efb5c82a365943"
        );
        assert_eq!(
            hex(&keys.answer),
            "de0bcf6e5ed66772dc1db863b13c18c19af9dd990f115b425bc413fc215b3506"
        );
        assert_eq!(hex(&keys.punch_tag(&ID)), "1b8ffa845a1296dc");
    }

    /// The host works the proof out again from the token it stored, so both ends must agree on
    /// every byte that goes in.
    #[test]
    fn a_rejoin_proof_names_its_token_invite_device_and_address() {
        let keys = Keys::new(&CODE);
        let (token, device) = ([5; 16], [1; 32]);
        let from = addrs();
        let proof = keys.rejoin_proof(&token, &device, &from);
        assert_eq!(hex(&proof), "54103932c4076f66e2fe3d2d5fb2fe75");
        assert_ne!(proof, keys.rejoin_proof(&[6; 16], &device, &from));
        assert_ne!(proof, keys.rejoin_proof(&token, &[2; 32], &from));
        let other = Keys::new(&[0; 20]);
        assert_ne!(proof, other.rejoin_proof(&token, &device, &from));
        let v4 = Addrs { v6: None, ..from };
        assert_ne!(proof, keys.rejoin_proof(&token, &device, &v4));
        let mut elsewhere = from;
        elsewhere.set("203.0.113.8:9770".parse().unwrap());
        assert_ne!(proof, keys.rejoin_proof(&token, &device, &elsewhere));
    }

    #[test]
    fn plaintexts_round_trip_and_fit_a_datagram() {
        let keys = Keys::new(&CODE);
        let smallest = Knock {
            fingerprint: [1; 32],
            name: String::new(),
            platform: String::new(),
            seen_at: Addrs::default(),
            local: Vec::new(),
            rejoin_proof: None,
        };
        for knock in [largest_knock(), smallest] {
            let sealed = keys.seal_knock(&ID, &knock);
            assert!(sealed.len() <= MAX_SEALED);
            assert_eq!(keys.open_knock(&ID, &sealed), Some(knock));
        }
        for answer in [
            Answer::Waiting,
            largest_go(),
            Answer::Denied(Denial::Declined),
            Answer::Denied(Denial::Ended),
            Answer::Denied(Denial::TooMany),
        ] {
            let sealed = keys.seal_answer(&ID, &answer);
            assert!(sealed.len() <= MAX_SEALED);
            assert_eq!(keys.open_answer(&ID, &sealed), Some(answer));
        }
    }

    #[test]
    fn sealing_cuts_what_is_too_long() {
        let mut knock = largest_knock();
        // 63 bytes, then a two-byte character across the limit.
        knock.name = format!("{}\u{e9}", "n".repeat(63));
        knock.platform.push('p');
        knock.local.push("10.0.0.1:1".parse().unwrap());
        let read = Knock::decode(&knock.encode()).unwrap();
        assert_eq!(read.name, "n".repeat(63));
        assert_eq!(read.platform, "p".repeat(16));
        assert_eq!(read.local, knock.local[..4]);
    }

    #[test]
    fn a_plaintext_with_bytes_missing_or_left_over_is_refused() {
        let knock = largest_knock().encode();
        let go = largest_go().encode();
        for cut in 0..knock.len() {
            assert_eq!(Knock::decode(&knock[..cut]), None);
        }
        for cut in 0..go.len() {
            assert_eq!(Answer::decode(&go[..cut]), None);
        }
        assert_eq!(Knock::decode(&[&knock[..], &[0]].concat()), None);
        assert_eq!(Answer::decode(&[&go[..], &[0]].concat()), None);
        assert_eq!(Answer::decode(&[3, 4]), None);
        assert_eq!(Answer::decode(&[4]), None);
        // A name of 65 bytes, and one that is not UTF-8.
        let long = [&[2, 65][..], &[b'n'; 65], &[0; 18]].concat();
        assert_eq!(Answer::decode(&long), None);
        let binary = [&[2, 1, 0xff][..], &[0; 18]].concat();
        assert_eq!(Answer::decode(&binary), None);
    }

    #[test]
    fn a_sealed_part_opens_only_unchanged_and_in_its_place() {
        let keys = Keys::new(&CODE);
        let sealed = keys.seal_knock(&ID, &largest_knock());
        assert_ne!(sealed, keys.seal_knock(&ID, &largest_knock()), "nonce");
        for i in 0..sealed.len() {
            let mut flipped = sealed.clone();
            flipped[i] ^= 1;
            assert_eq!(keys.open_knock(&ID, &flipped), None, "byte {i}");
        }
        assert_eq!(keys.open_knock(&ID, &sealed[..11]), None);
        assert_eq!(keys.open_knock(&[0; 16], &sealed), None, "knock id");
        assert_eq!(Keys::new(&[0; 20]).open_knock(&ID, &sealed), None, "code");

        // One change of the associated data at a time, under the right key.
        let aad = keys.aad(KNOCK, &ID);
        assert!(open(&keys.knock, &aad, &sealed).is_some());
        assert_eq!(open(&keys.answer, &aad, &sealed), None, "key");
        for i in 0..aad.len() {
            let mut other = aad.clone();
            other[i] ^= 1;
            assert_eq!(open(&keys.knock, &other, &sealed), None, "aad byte {i}");
        }
    }
}
