//! A nonblocking Unix socket connection with one deadline for all of it, including every read
//! behind `read_line`: the pty host's and Orca's (`orca::refresh`).

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

pub struct Stream {
    socket: UnixStream,
    deadline: Instant,
}

impl Stream {
    pub fn connect(path: &Path, deadline: Instant) -> io::Result<Self> {
        let stream = Self {
            socket: nonblocking_socket()?,
            deadline,
        };
        let (addr, len) = address(path)?;
        let fd = stream.socket.as_raw_fd();
        stream.remaining()?;

        // SAFETY: fd is a live Unix socket and len covers the initialized address and terminator.
        if unsafe { libc::connect(fd, (&raw const addr).cast(), len) } < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EINPROGRESS) {
                return Err(error);
            }
            stream.wait(libc::POLLOUT)?;
            if let Some(error) = stream.socket.take_error()? {
                return Err(error);
            }
        }
        Ok(stream)
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }

    fn wait(&self, events: libc::c_short) -> io::Result<()> {
        let mut fd = libc::pollfd {
            fd: self.socket.as_raw_fd(),
            events,
            revents: 0,
        };

        loop {
            let millis = self.remaining()?.as_nanos().div_ceil(1_000_000);
            let timeout = i32::try_from(millis).unwrap_or(i32::MAX);
            // SAFETY: poll may write revents on exactly one live pollfd.
            let ready = unsafe { libc::poll(&mut fd, 1, timeout) };
            if ready > 0 {
                return Ok(());
            }

            if ready < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }

    fn transfer(
        &self,
        events: libc::c_short,
        mut operation: impl FnMut(&UnixStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            self.remaining()?;
            match operation(&self.socket) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.wait(events)?,
                result => return result,
            }
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(libc::POLLIN, |mut socket| socket.read(buf))
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(libc::POLLOUT, |mut socket| socket.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

// UnixStream::connect cannot set nonblocking mode before connecting to a full listen queue.
fn nonblocking_socket() -> io::Result<UnixStream> {
    #[cfg(target_os = "linux")]
    let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    #[cfg(not(target_os = "linux"))]
    let kind = libc::SOCK_STREAM;
    // SAFETY: AF_UNIX with stream type and the default protocol takes no pointers.
    let fd = unsafe { libc::socket(libc::AF_UNIX, kind, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: socket returned a new stream descriptor. Transfer ownership exactly once.
    let socket = unsafe { UnixStream::from_raw_fd(fd) };

    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: fd is still owned by socket; F_SETFD takes an integer flag.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        socket.set_nonblocking(true)?;
    }
    Ok(socket)
}

fn address(path: &Path) -> io::Result<(libc::sockaddr_un, libc::socklen_t)> {
    // SAFETY: the address contains only integer fields. Zeroes also terminate sun_path.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0) || bytes.len() >= addr.sun_path.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    for (dst, &byte) in addr.sun_path.iter_mut().zip(bytes) {
        *dst = byte as libc::c_char;
    }
    let len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    Ok((addr, len as libc::socklen_t))
}
