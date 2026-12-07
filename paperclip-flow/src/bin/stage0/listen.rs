//! A loopback listener that gives each connection to a handler, on its own thread, until it is
//! dropped: the stage-0 stand-ins for flow-proxy and the MCP server share it.

use crate::{Result, log};
use std::{
    io,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const POLL: Duration = Duration::from_millis(20);

pub(crate) struct Listening {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Listening {
    /// Accept on `listener` and call `handle` with each connection. Any accept error other than
    /// "none yet" repeats at each try, so the loop stops and logs why under `name`.
    pub(crate) fn start(
        listener: TcpListener,
        name: &'static str,
        mut handle: impl FnMut(TcpStream, SocketAddr) + Send + 'static,
    ) -> Result<Self> {
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();

        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, peer)) => handle(stream, peer),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                    Err(error) => {
                        let _ = log(format!("{name}: accept failed, it stops ({error})"));
                        return;
                    }
                }
            }
        });

        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
