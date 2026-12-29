//! Keep other loopback clients out of a private native proof. Requests are
//! serial: publish one bound source port before connecting, then hold that
//! socket through its response. No special HTTP headers enter the recording.
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{self, AddressFamily, SocketType, ipproto};
use std::fs::File;
use std::io::{self, Seek, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub(super) struct Loopback {
    pub addr: SocketAddr,
    peer: Option<File>,
}

impl Loopback {
    pub fn new(port: u16, cmd: &mut Command, recording: Option<&Path>) -> Result<Self, String> {
        let peer = if let Some(path) = recording {
            cmd.env("SLIME_RECORD_OUT", path)
                .env("SLIME_REPLAY_LISTENER", port.to_string());
            let mut peer_path = path.as_os_str().to_owned();
            peer_path.push(".peer");
            let mut peer =
                File::create_new(peer_path).map_err(|e| format!("create replay peer file: {e}"))?;
            // The child can listen before our first connect attempt.
            peer.write_all(&[0, 0])
                .map_err(|e| format!("initialize replay peer file: {e}"))?;
            Some(peer)
        } else {
            None
        };
        Ok(Self {
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            peer,
        })
    }

    pub fn connect(&self, timeout: Duration) -> io::Result<TcpStream> {
        let Some(mut peer) = self.peer.as_ref() else {
            return TcpStream::connect_timeout(&self.addr, timeout);
        };
        let fd = net::socket(AddressFamily::INET, SocketType::STREAM, Some(ipproto::TCP))?;
        #[cfg(unix)]
        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
        let stream = TcpStream::from(fd);
        net::bind(&stream, &SocketAddr::new(self.addr.ip(), 0))?;
        let source = stream.local_addr()?;
        if source == self.addr {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        peer.rewind()?;
        peer.write_all(&source.port().to_be_bytes())?;

        stream.set_nonblocking(true)?;
        match net::connect(&stream, &self.addr) {
            Ok(()) => {}
            Err(rustix::io::Errno::INPROGRESS | rustix::io::Errno::WOULDBLOCK) => {
                let mut socket = [PollFd::new(&stream, PollFlags::OUT)];
                let wait = Timespec::try_from(timeout).map_err(|_| io::ErrorKind::InvalidInput)?;
                if poll(&mut socket, Some(&wait))? == 0 {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                if let Some(error) = stream.take_error()? {
                    return Err(error);
                }
            }
            Err(error) => return Err(error.into()),
        }
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
}
