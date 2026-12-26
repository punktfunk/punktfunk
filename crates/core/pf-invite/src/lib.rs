//! The packets of friend invites, version 2: one UDP datagram per message.
//!
//! A host behind a home router and an invited device learn each other's public address from the
//! invite server, then send to each other directly. [`Message`] is every datagram the three
//! exchange. Integers are big-endian. The packets share the host's stream socket: media starts
//! with `0x00..=0x0F` and QUIC with `0x40..=0xFF`, so [`is_invite`] tells them apart.
//!
//! What the host and the device tell each other travels as `sealed` bytes that the server can't
//! read. The host opens an invite with a random token that only the server is sent, and the
//! invite's id is that token's hash (`invite_id`). The server knows the host by the token, so
//! whoever has only the link, which carries the id, can't open the invite.
//!
//! Feature `seal` adds the keys and plaintexts (`seal`), feature `relay` the server's rules as a
//! state machine without I/O (`relay`). The bare crate has no dependency.
//!
//! Decoding takes bytes from anyone: it never panics, borrows instead of allocating, and accepts
//! exactly the bytes a message defines.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

#[cfg(feature = "relay")]
pub mod relay;
#[cfg(feature = "seal")]
pub mod seal;

/// The protocol version this crate speaks.
pub const VERSION: u8 = 2;
/// What the server matches the host and the device by.
pub type InviteId = [u8; 10];
/// A Hello is padded to this length, so the Cookie that answers it is never larger.
pub const HELLO_LEN: usize = 64;
/// A Knock is padded to this length, so the KnockFwd it causes is never larger.
pub const KNOCK_LEN: usize = 512;
/// The most `sealed` bytes a message carries: a KnockFwd with two addresses then fits [`KNOCK_LEN`].
pub const MAX_SEALED: usize = KNOCK_LEN - (HEADER_LEN + 10 + 16 + ADDRS_MAX_LEN + 2);

/// `0x10`, then "PFIV".
const MAGIC: [u8; 5] = *b"\x10PFIV";
const HEADER_LEN: usize = MAGIC.len() + 2;
/// A count, an IPv4 and an IPv6 address.
const ADDRS_MAX_LEN: usize = 1 + 7 + 19;
/// A nonce and a tag around an empty ciphertext.
const MIN_SEALED: usize = 12 + 16;

const HELLO: u8 = 1;
const COOKIE: u8 = 2;
const REGISTER: u8 = 3;
const REGISTERED: u8 = 4;
const UNREGISTER: u8 = 5;
const KNOCK: u8 = 6;
const KNOCK_FWD: u8 = 7;
const ANSWER: u8 = 8;
const ANSWER_FWD: u8 = 9;
const GONE: u8 = 10;
const UNSUPPORTED: u8 = 11;
const PUNCH: u8 = 12;

/// Whether a datagram from the shared socket is an invite packet, of any version.
pub fn is_invite(datagram: &[u8]) -> bool {
    datagram.starts_with(&MAGIC)
}

/// The addresses one end is seen at: at most one per address family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Addrs {
    pub v4: Option<SocketAddrV4>,
    pub v6: Option<SocketAddrV6>,
}

impl Addrs {
    /// Puts `addr` in the place of the one known for its family.
    pub fn set(&mut self, addr: SocketAddr) {
        match addr {
            SocketAddr::V4(a) => self.v4 = Some(a),
            SocketAddr::V6(a) => self.v6 = Some(a),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = SocketAddr> + use<> {
        let v6 = self.v6.map(SocketAddr::V6);
        self.v4.map(SocketAddr::V4).into_iter().chain(v6)
    }
}

/// One datagram. `sealed` is nonce, ciphertext and tag, at most [`MAX_SEALED`] bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message<'a> {
    /// Anyone to the server: asks for a cookie.
    Hello,
    /// Server to sender: the proof to echo, and the address the server saw the sender at.
    Cookie { cookie: [u8; 16], addr: SocketAddr },
    /// Host to server: opens an invite or keeps it open.
    Register {
        cookie: [u8; 16],
        invite_id: InviteId,
        token: [u8; 16],
    },
    /// Server to host: the address the server saw the host at.
    Registered {
        invite_id: InviteId,
        addr: SocketAddr,
    },
    /// Host to server: forget the invite now.
    Unregister {
        cookie: [u8; 16],
        invite_id: InviteId,
        token: [u8; 16],
    },
    /// Device to server: a sealed request for the host.
    Knock {
        cookie: [u8; 16],
        invite_id: InviteId,
        knock_id: [u8; 16],
        sealed: &'a [u8],
    },
    /// Server to host: a Knock, and the addresses the server saw the device at.
    KnockFwd {
        invite_id: InviteId,
        knock_id: [u8; 16],
        addrs: Addrs,
        sealed: &'a [u8],
    },
    /// Host to server: where one knock stands, sealed for the device.
    Answer {
        cookie: [u8; 16],
        invite_id: InviteId,
        token: [u8; 16],
        knock_id: [u8; 16],
        sealed: &'a [u8],
    },
    /// Server to device: the Answer.
    AnswerFwd {
        knock_id: [u8; 16],
        sealed: &'a [u8],
    },
    /// Server to device: no host is registered for this invite.
    Gone { invite_id: InviteId },
    /// Server to sender: the versions the server speaks.
    Unsupported { lowest: u8, highest: u8 },
    /// Host and device, directly to each other. `answers` marks the reply to a punch.
    Punch { tag: [u8; 8], answers: bool },
}

/// Why a datagram is no [`Message`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The first five bytes are not an invite packet's.
    NotInvite,
    /// An invite packet of this other version.
    Version(u8),
    /// Of our version, but not the bytes of any message.
    Malformed,
}

/// Which side of an exchange with the invite server speaks the older protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outdated {
    /// The host or the device that reads the answer.
    Sender,
    Server,
}

impl Outdated {
    /// What an answer of the invite server says about it. `None`: it speaks our version.
    pub fn of(answer: &Result<Message, DecodeError>) -> Option<Self> {
        let (lowest, highest) = match *answer {
            Ok(Message::Unsupported { lowest, highest }) => (lowest, highest),
            // A server of another version writes its own version in front of its Unsupported.
            Err(DecodeError::Version(v)) => (v, v),
            _ => return None,
        };
        match VERSION {
            v if v < lowest => Some(Outdated::Sender),
            v if v > highest => Some(Outdated::Server),
            _ => None,
        }
    }
}

impl<'a> Message<'a> {
    /// The datagram to send.
    ///
    /// # Panics
    /// When `sealed` is longer than [`MAX_SEALED`]. Decoded and freshly sealed bytes never are.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HELLO_LEN);
        out.extend(MAGIC);
        out.push(VERSION);
        match self {
            Message::Hello => {
                out.push(HELLO);
                out.resize(HELLO_LEN, 0);
            }
            Message::Cookie { cookie, addr } => {
                out.push(COOKIE);
                out.extend(cookie);
                put_addr(&mut out, *addr);
            }
            Message::Register {
                cookie,
                invite_id,
                token,
            } => {
                out.push(REGISTER);
                out.extend([&cookie[..], invite_id, token].concat());
            }
            Message::Registered { invite_id, addr } => {
                out.push(REGISTERED);
                out.extend(invite_id);
                put_addr(&mut out, *addr);
            }
            Message::Unregister {
                cookie,
                invite_id,
                token,
            } => {
                out.push(UNREGISTER);
                out.extend([&cookie[..], invite_id, token].concat());
            }
            Message::Knock {
                cookie,
                invite_id,
                knock_id,
                sealed,
            } => {
                out.push(KNOCK);
                out.extend([&cookie[..], invite_id, knock_id].concat());
                put_sealed(&mut out, sealed);
                out.resize(KNOCK_LEN, 0);
            }
            Message::KnockFwd {
                invite_id,
                knock_id,
                addrs,
                sealed,
            } => {
                out.push(KNOCK_FWD);
                out.extend([&invite_id[..], knock_id].concat());
                put_addrs(&mut out, addrs);
                put_sealed(&mut out, sealed);
            }
            Message::Answer {
                cookie,
                invite_id,
                token,
                knock_id,
                sealed,
            } => {
                out.push(ANSWER);
                out.extend([&cookie[..], invite_id, token, knock_id].concat());
                put_sealed(&mut out, sealed);
            }
            Message::AnswerFwd { knock_id, sealed } => {
                out.push(ANSWER_FWD);
                out.extend(knock_id);
                put_sealed(&mut out, sealed);
            }
            Message::Gone { invite_id } => {
                out.push(GONE);
                out.extend(invite_id);
            }
            Message::Unsupported { lowest, highest } => {
                out.extend([UNSUPPORTED, *lowest, *highest]);
            }
            Message::Punch { tag, answers } => {
                out.push(PUNCH);
                out.extend(tag);
                out.push(u8::from(*answers));
            }
        }
        out
    }

    /// Reads one datagram.
    pub fn decode(datagram: &'a [u8]) -> Result<Self, DecodeError> {
        let body = datagram
            .strip_prefix(&MAGIC)
            .ok_or(DecodeError::NotInvite)?;
        let (&[version, kind], body) = body.split_first_chunk().ok_or(DecodeError::Malformed)?;
        if version != VERSION {
            return Err(DecodeError::Version(version));
        }
        let mut body = Reader(body);
        let message = body.message(kind).ok_or(DecodeError::Malformed)?;
        let complete = match message {
            Message::Hello => datagram.len() == HELLO_LEN && body.is_zero(),
            Message::Knock { .. } => datagram.len() == KNOCK_LEN && body.is_zero(),
            _ => body.0.is_empty(),
        };
        complete.then_some(message).ok_or(DecodeError::Malformed)
    }
}

fn put_addr(out: &mut Vec<u8>, addr: SocketAddr) {
    match addr {
        SocketAddr::V4(a) => {
            out.push(4);
            out.extend(a.ip().octets());
        }
        SocketAddr::V6(a) => {
            out.push(6);
            out.extend(a.ip().octets());
        }
    }
    out.extend(addr.port().to_be_bytes());
}

fn put_addrs(out: &mut Vec<u8>, addrs: &Addrs) {
    out.push(addrs.iter().count() as u8);
    for addr in addrs.iter() {
        put_addr(out, addr);
    }
}

fn put_sealed(out: &mut Vec<u8>, sealed: &[u8]) {
    assert!(sealed.len() <= MAX_SEALED, "sealed part over MAX_SEALED");
    out.extend((sealed.len() as u16).to_be_bytes());
    out.extend(sealed);
}

/// What is left of a body. Each read is `None` past the end.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn message(&mut self, kind: u8) -> Option<Message<'a>> {
        Some(match kind {
            HELLO => Message::Hello,
            COOKIE => Message::Cookie {
                cookie: self.array()?,
                addr: self.addr()?,
            },
            REGISTER => Message::Register {
                cookie: self.array()?,
                invite_id: self.array()?,
                token: self.array()?,
            },
            REGISTERED => Message::Registered {
                invite_id: self.array()?,
                addr: self.addr()?,
            },
            UNREGISTER => Message::Unregister {
                cookie: self.array()?,
                invite_id: self.array()?,
                token: self.array()?,
            },
            KNOCK => Message::Knock {
                cookie: self.array()?,
                invite_id: self.array()?,
                knock_id: self.array()?,
                sealed: self.sealed()?,
            },
            KNOCK_FWD => Message::KnockFwd {
                invite_id: self.array()?,
                knock_id: self.array()?,
                addrs: self.addrs()?,
                sealed: self.sealed()?,
            },
            ANSWER => Message::Answer {
                cookie: self.array()?,
                invite_id: self.array()?,
                token: self.array()?,
                knock_id: self.array()?,
                sealed: self.sealed()?,
            },
            ANSWER_FWD => Message::AnswerFwd {
                knock_id: self.array()?,
                sealed: self.sealed()?,
            },
            GONE => Message::Gone {
                invite_id: self.array()?,
            },
            UNSUPPORTED => Message::Unsupported {
                lowest: self.byte()?,
                highest: self.byte()?,
            },
            PUNCH => Message::Punch {
                tag: self.array()?,
                answers: self.byte()? & 1 != 0,
            },
            _ => return None,
        })
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    fn byte(&mut self) -> Option<u8> {
        self.array().map(|[b]| b)
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_be_bytes)
    }

    fn addr(&mut self) -> Option<SocketAddr> {
        let ip = match self.byte()? {
            4 => Ipv4Addr::from(self.array::<4>()?).into(),
            6 => Ipv6Addr::from(self.array::<16>()?).into(),
            _ => return None,
        };
        Some(SocketAddr::new(ip, self.u16()?))
    }

    /// A second address of one family makes the list malformed.
    fn addrs(&mut self) -> Option<Addrs> {
        let mut addrs = Addrs::default();
        let count = self.byte()?;
        for _ in 0..count {
            addrs.set(self.addr()?);
        }
        (addrs.iter().count() == usize::from(count)).then_some(addrs)
    }

    fn sealed(&mut self) -> Option<&'a [u8]> {
        let len = usize::from(self.u16()?);
        (MIN_SEALED..=MAX_SEALED)
            .contains(&len)
            .then(|| self.bytes(len))?
    }

    fn is_zero(&self) -> bool {
        self.0.iter().all(|&b| b == 0)
    }
}

/// Crockford's base32 digits: no I, L, O or U.
const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// An invite's code (`seal::Keys::code`) as the 32 characters its link shows.
pub fn link_code(code: &[u8; 20]) -> String {
    let digits = code.chunks_exact(10).flat_map(|half| {
        let mut bits = [0; 16];
        bits[6..].copy_from_slice(half);
        let bits = u128::from_be_bytes(bits);
        (0..16)
            .rev()
            .map(move |i| DIGITS[(bits >> (5 * i)) as usize & 31])
    });
    digits.map(char::from).collect()
}

/// The code behind a link's 32 characters. Lower case is the same as upper case, `I` and `L`
/// read as `1`, `O` reads as `0`.
pub fn parse_link_code(text: &str) -> Option<[u8; 20]> {
    if text.len() != 32 {
        return None;
    }
    let mut code = [0; 20];
    let halves = text.as_bytes().chunks_exact(16);
    for (half, out) in halves.zip(code.chunks_exact_mut(10)) {
        let mut bits = 0u128;
        for c in half {
            let c = match c.to_ascii_uppercase() {
                b'I' | b'L' => b'1',
                b'O' => b'0',
                c => c,
            };
            bits = bits << 5 | DIGITS.iter().position(|&d| d == c)? as u128;
        }
        out.copy_from_slice(&bits.to_be_bytes()[6..]);
    }
    Some(code)
}

/// The id of the invite that `token` opens. Only whoever holds the token can name it.
#[cfg(any(feature = "seal", feature = "relay"))]
pub fn invite_id(token: &[u8; 16]) -> InviteId {
    let mac = hmac(b"punktfunk invite id", &[token]);
    std::array::from_fn(|i| mac[i])
}

/// HMAC-SHA-256 over the parts in order.
#[cfg(any(feature = "seal", feature = "relay"))]
fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac =
        <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(key).expect("hmac takes any key length");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const V4: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 9770));
    const V6: SocketAddr = SocketAddr::V6(SocketAddrV6::new(
        Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 9),
        9771,
        0,
        0,
    ));

    fn both() -> Addrs {
        let mut addrs = Addrs::default();
        addrs.set(V6);
        addrs.set(V4);
        addrs
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn every_message_round_trips() {
        let (cookie, invite_id, token, knock_id) = ([1; 16], [2; 10], [3; 16], [4; 16]);
        let sealed = &[5; MAX_SEALED][..];
        let messages = [
            Message::Hello,
            Message::Cookie { cookie, addr: V4 },
            Message::Cookie { cookie, addr: V6 },
            Message::Register {
                cookie,
                invite_id,
                token,
            },
            Message::Registered {
                invite_id,
                addr: V6,
            },
            Message::Unregister {
                cookie,
                invite_id,
                token,
            },
            Message::Knock {
                cookie,
                invite_id,
                knock_id,
                sealed,
            },
            Message::KnockFwd {
                invite_id,
                knock_id,
                addrs: both(),
                sealed,
            },
            Message::KnockFwd {
                invite_id,
                knock_id,
                addrs: Addrs::default(),
                sealed: &sealed[..MIN_SEALED],
            },
            Message::Answer {
                cookie,
                invite_id,
                token,
                knock_id,
                sealed,
            },
            Message::AnswerFwd { knock_id, sealed },
            Message::Gone { invite_id },
            Message::Unsupported {
                lowest: 1,
                highest: 3,
            },
            Message::Punch {
                tag: [6; 8],
                answers: false,
            },
            Message::Punch {
                tag: [6; 8],
                answers: true,
            },
        ];
        for message in messages {
            let datagram = message.encode();
            assert!(is_invite(&datagram));
            if matches!(message, Message::KnockFwd { .. }) {
                assert!(datagram.len() <= KNOCK_LEN);
            }
            assert_eq!(Message::decode(&datagram), Ok(message));
            // No strict prefix is a message, and neither is one byte more.
            for cut in MAGIC.len()..datagram.len() {
                assert_eq!(
                    Message::decode(&datagram[..cut]),
                    Err(DecodeError::Malformed)
                );
            }
            let longer = [&datagram[..], &[0]].concat();
            assert_eq!(Message::decode(&longer), Err(DecodeError::Malformed));
        }
    }

    #[test]
    fn exact_bytes() {
        let hello = Message::Hello.encode();
        assert_eq!(hex(&hello), format!("10504649560201{}", "00".repeat(57)));

        let register = Message::Register {
            cookie: [0xc0; 16],
            invite_id: [0x1d; 10],
            token: [0x70; 16],
        };
        assert_eq!(
            hex(&register.encode()),
            format!(
                "10504649560203{}{}{}",
                "c0".repeat(16),
                "1d".repeat(10),
                "70".repeat(16)
            )
        );

        let knock = Message::Knock {
            cookie: [0xc0; 16],
            invite_id: [0x1d; 10],
            knock_id: [0x4b; 16],
            sealed: &[0x5e; 300],
        };
        assert_eq!(
            hex(&knock.encode()),
            format!(
                "10504649560206{}{}{}012c{}{}",
                "c0".repeat(16),
                "1d".repeat(10),
                "4b".repeat(16),
                "5e".repeat(300),
                "00".repeat(161)
            )
        );

        let punch = Message::Punch {
            tag: [1, 2, 3, 4, 5, 6, 7, 8],
            answers: true,
        };
        assert_eq!(hex(&punch.encode()), "1050464956020c010203040506070801");

        let fwd = Message::KnockFwd {
            invite_id: [0x1d; 10],
            knock_id: [0x4b; 16],
            addrs: both(),
            sealed: &[0x5e; 28],
        };
        assert_eq!(
            hex(&fwd.encode()),
            format!(
                "10504649560207{}{}0204cb007107262a0620010db8000000000000000000000009262b001c{}",
                "1d".repeat(10),
                "4b".repeat(16),
                "5e".repeat(28)
            )
        );
    }

    #[test]
    fn decode_rejects_what_is_no_message() {
        use DecodeError::*;
        assert!(!is_invite(b""));
        assert!(!is_invite(b"\x10PFI"));
        assert_eq!(Message::decode(b""), Err(NotInvite));
        assert_eq!(Message::decode(b"\x40PFIV\x02\x01"), Err(NotInvite));
        assert_eq!(Message::decode(b"\x10PFIV"), Err(Malformed));
        assert_eq!(Message::decode(b"\x10PFIV\x01\x01"), Err(Version(1)));
        assert_eq!(Message::decode(b"\x10PFIV\x00\x01"), Err(Version(0)));
        for unknown in [0, 13, 255] {
            let datagram = [b"\x10PFIV\x02", &[unknown][..]].concat();
            assert_eq!(Message::decode(&datagram), Err(Malformed));
        }

        // Padding is zero.
        let mut hello = Message::Hello.encode();
        hello[63] = 1;
        assert_eq!(Message::decode(&hello), Err(Malformed));

        let sealed = &[5; 40][..];
        let fwd = Message::KnockFwd {
            invite_id: [0; 10],
            knock_id: [0; 16],
            addrs: both(),
            sealed,
        }
        .encode();
        let count = HEADER_LEN + 26;
        let v4 = &fwd[count + 1..count + 8];
        let tail = &fwd[count + ADDRS_MAX_LEN..];
        // Three addresses, two of one family, and a family that is neither.
        let three = [&fwd[..count], &[3], &fwd[count + 1..count + 27], v4, tail].concat();
        let twice = [&fwd[..count], &[2], v4, v4, tail].concat();
        assert_eq!(Message::decode(&three), Err(Malformed));
        assert_eq!(Message::decode(&twice), Err(Malformed));
        let mut family = fwd.clone();
        family[count + 1] = 5;
        assert_eq!(Message::decode(&family), Err(Malformed));

        // A sealed length past the datagram, below a nonce and tag, and above the most.
        let answer = |len: u16, bytes: usize| {
            let mut d = Message::AnswerFwd {
                knock_id: [0; 16],
                sealed,
            }
            .encode();
            d.truncate(HEADER_LEN + 16);
            d.extend(len.to_be_bytes());
            d.resize(d.len() + bytes, 5);
            d
        };
        assert!(Message::decode(&answer(40, 40)).is_ok());
        for (len, bytes) in [(41, 40), (u16::MAX, 40), (27, 27), (451, 451)] {
            let datagram = answer(len, bytes);
            assert_eq!(Message::decode(&datagram), Err(Malformed), "{len}");
        }
    }

    #[test]
    fn an_answer_says_which_side_is_outdated() {
        // The server names its own version in the header or, speaking ours, in the body.
        let of = |header: u8, lowest, highest| {
            let mut answer = Message::Unsupported { lowest, highest }.encode();
            answer[5] = header;
            Outdated::of(&Message::decode(&answer))
        };
        assert_eq!(of(3, 3, 3), Some(Outdated::Sender));
        assert_eq!(of(2, 3, 4), Some(Outdated::Sender));
        assert_eq!(of(1, 1, 1), Some(Outdated::Server));
        assert_eq!(of(2, 1, 1), Some(Outdated::Server));
        assert_eq!(of(2, 1, 2), None);
        assert_eq!(Outdated::of(&Ok(Message::Hello)), None);
        assert_eq!(Outdated::of(&Err(DecodeError::Malformed)), None);
    }

    #[test]
    fn link_code_round_trips_and_forgives_look_alikes() {
        let half = [0x00, 0x44, 0x32, 0x14, 0xc7, 0x42, 0x54, 0xb6, 0x35, 0xcf];
        let code: [u8; 20] = [half, [0xff; 10]].concat().try_into().unwrap();
        assert_eq!(link_code(&code), "0123456789ABCDEFZZZZZZZZZZZZZZZZ");
        assert_eq!(link_code(&[0; 20]), "0".repeat(32));
        for code in [code, [0; 20], [0xff; 20]] {
            assert_eq!(parse_link_code(&link_code(&code)), Some(code));
        }
        for alike in ["oi23456789abcdef", "OL23456789ABCDEF"] {
            let text = format!("{alike}{}", "z".repeat(16));
            assert_eq!(parse_link_code(&text), Some(code));
        }
    }

    #[test]
    fn link_code_rejects_the_wrong_length_or_character() {
        for code in [
            "",
            "0123456789ABCDEF",
            "0123456789ABCDEF0123456789ABCDE",
            "0123456789ABCDEF0123456789ABCDEF0",
            "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF",
            "0123456789ABCDEF0123456789ABCDEU",
            "0123-56789ABCDEF0123456789ABCDEF",
            "0123456789ABCDEF0123456789ABCD\u{e9}",
        ] {
            assert_eq!(parse_link_code(code), None, "{code}");
        }
    }
}
