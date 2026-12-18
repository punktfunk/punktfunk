//! One message per `SOCK_SEQPACKET` datagram, its descriptors as `SCM_RIGHTS`. A datagram of
//! zero bytes is the peer closing. Every send is `MSG_DONTWAIT`: a full socket is
//! [`io::ErrorKind::WouldBlock`], never a wait, so neither side blocks on the other. A receive
//! refuses a datagram longer than [`MAX_MSG`] or carrying more than [`MAX_POOL`] descriptors,
//! and closes any descriptor that came with a refused one.

use crate::msg::{Msg, MAX_MSG};
use crate::MAX_POOL;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{BorrowedFd, OwnedFd};

/// Room for [`MAX_POOL`] descriptors and no more, so one more trips `MSG_CTRUNC`.
const CMSG_RECV: usize = rustix::cmsg_aligned_space!(ScmRights(MAX_POOL));

/// Receive control space, aligned for `cmsghdr` so none of it is lost to alignment.
#[repr(C, align(8))]
struct CmsgStore([MaybeUninit<u8>; CMSG_RECV]);

/// Send `msg` with `fds`. The kernel duplicates the descriptors; the caller keeps its own.
pub fn send(sock: BorrowedFd<'_>, msg: &Msg, fds: &[BorrowedFd<'_>]) -> io::Result<()> {
    let mut out = [0u8; MAX_MSG];
    let n = msg.encode(&mut out);
    send_bytes(sock, &out[..n], fds)
}

/// One datagram of raw `bytes`, at most [`MAX_MSG`] of them, with at most [`MAX_POOL`]
/// descriptors.
pub fn send_bytes(sock: BorrowedFd<'_>, bytes: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_MSG || fds.len() > MAX_POOL {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "vr message out of bounds",
        ));
    }
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_POOL))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "vr message descriptors do not fit",
        ));
    }
    let n = rustix::net::sendmsg(
        sock,
        &[IoSlice::new(bytes)],
        &mut control,
        SendFlags::NOSIGNAL | SendFlags::DONTWAIT,
    )?;
    if n != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "short send on a SOCK_SEQPACKET socket",
        ));
    }
    Ok(())
}

/// The next datagram into `buf`: its length and its descriptors, in the sender's order. A
/// non-blocking socket with nothing queued is `WouldBlock`; a closed peer is `UnexpectedEof`.
pub fn recv(sock: BorrowedFd<'_>, buf: &mut [u8; MAX_MSG]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut store = CmsgStore([MaybeUninit::uninit(); CMSG_RECV]);
    let mut control = RecvAncillaryBuffer::new(&mut store.0);
    let msg = rustix::net::recvmsg(
        sock,
        &mut [IoSliceMut::new(buf)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    // Owned before any early return, so a refused datagram's descriptors close here.
    let fds: Vec<OwnedFd> = control
        .drain()
        .filter_map(|m| match m {
            RecvAncillaryMessage::ScmRights(fds) => Some(fds),
            _ => None,
        })
        .flatten()
        .collect();
    if msg.flags.contains(ReturnFlags::CTRUNC) || fds.len() > MAX_POOL {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("vr message carried more than {MAX_POOL} descriptors"),
        ));
    }
    if msg.flags.contains(ReturnFlags::TRUNC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("vr message longer than {MAX_MSG} bytes"),
        ));
    }
    if msg.bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "vr peer closed",
        ));
    }
    Ok((msg.bytes, fds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msg::{decode, tests::every_kind, Sender};
    use rustix::net::{socketpair, AddressFamily, SocketFlags, SocketType};
    use std::io::{Read, Write};
    use std::os::fd::AsFd;

    fn pair() -> (OwnedFd, OwnedFd) {
        socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .unwrap()
    }

    #[test]
    fn messages_and_descriptors_cross_in_order() {
        let (a, b) = pair();
        let mut buf = [0u8; MAX_MSG];
        let pipes: Vec<_> = (0..2).map(|_| std::io::pipe().unwrap()).collect();
        for (i, (_, w)) in pipes.iter().enumerate() {
            (&*w).write_all(&[b'0' + i as u8]).unwrap();
        }
        let Msg::Pool(pool) = every_kind()[6] else {
            unreachable!()
        };
        let fds: Vec<BorrowedFd> = pipes.iter().map(|(r, _)| r.as_fd()).collect();
        send(a.as_fd(), &Msg::Pool(pool), &fds).unwrap();
        let (n, got) = recv(b.as_fd(), &mut buf).unwrap();
        assert_eq!(
            decode(&buf[..n], got.len(), Sender::Host),
            Ok(Msg::Pool(pool))
        );
        for (i, fd) in got.into_iter().enumerate() {
            let mut byte = [0u8];
            std::fs::File::from(fd).read_exact(&mut byte).unwrap();
            assert_eq!(byte[0], b'0' + i as u8);
        }
        assert_eq!(
            recv(b.as_fd(), &mut buf).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(a);
        assert_eq!(
            recv(b.as_fd(), &mut buf).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn an_oversized_datagram_is_refused() {
        let (a, b) = pair();
        rustix::net::send(a.as_fd(), &[1u8; MAX_MSG + 1], SendFlags::empty()).unwrap();
        let mut buf = [0u8; MAX_MSG];
        assert_eq!(
            recv(b.as_fd(), &mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(send_bytes(a.as_fd(), &[1u8; MAX_MSG + 1], &[]).is_err());
    }

    #[test]
    fn one_descriptor_too_many_is_refused() {
        let (a, b) = pair();
        let pipes: Vec<_> = (0..MAX_POOL + 1)
            .map(|_| std::io::pipe().unwrap())
            .collect();
        let fds: Vec<BorrowedFd> = pipes.iter().map(|(r, _)| r.as_fd()).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_POOL + 1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
        rustix::net::sendmsg(
            a.as_fd(),
            &[IoSlice::new(b"x")],
            &mut control,
            SendFlags::empty(),
        )
        .unwrap();
        let mut buf = [0u8; MAX_MSG];
        assert_eq!(
            recv(b.as_fd(), &mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(send_bytes(a.as_fd(), b"x", &fds).is_err());
    }
}
