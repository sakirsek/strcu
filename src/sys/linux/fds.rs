//! An open file or connection sent over a socket from one process to another.

use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

use anyhow::{Context, Result};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, recvmsg,
    sendmsg,
};

/// Sends it with one byte, which the other end reads with `take`.
pub fn send(over: impl AsFd, file: impl AsFd) -> Result<()> {
    let files = [file.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut with = SendAncillaryBuffer::new(&mut space);
    with.push(SendAncillaryMessage::ScmRights(&files));
    sendmsg(over, &[IoSlice::new(&[0])], &mut with, SendFlags::NOSIGNAL).context("handing the file over")?;
    Ok(())
}

pub fn take(over: impl AsFd) -> Result<OwnedFd> {
    let mut mark = [0u8; 1];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut with = RecvAncillaryBuffer::new(&mut space);
    recvmsg(over, &mut [IoSliceMut::new(&mut mark)], &mut with, RecvFlags::CMSG_CLOEXEC).context("taking the file over")?;
    let file = with.drain().find_map(|m| match m {
        RecvAncillaryMessage::ScmRights(mut files) => files.next(),
        _ => None,
    });
    file.context("no file came")
}
