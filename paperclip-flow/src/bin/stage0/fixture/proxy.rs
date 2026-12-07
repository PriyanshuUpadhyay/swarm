//! A stand-in for flow-proxy. The agent profile lets a boxed agent reach only `agent_api_url`,
//! so this passes each loopback connection on to scratch Paperclip unchanged.

use crate::{Result, listen::Listening};
use std::{
    io,
    net::{Shutdown, TcpListener, TcpStream},
    thread,
};

pub(crate) struct Proxy {
    pub(crate) url: String,
    pub(crate) port: u16,
    _listening: Listening,
}

impl Proxy {
    /// A stopped forwarder logs why; the check then fails on the agent's connection.
    pub(crate) fn start(paperclip_port: u16) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let listening = Listening::start(listener, "stage0 proxy", move |client, _| {
            thread::spawn(move || pass(client, paperclip_port));
        })?;

        Ok(Self {
            url: crate::api_url(port),
            port,
            _listening: listening,
        })
    }
}

/// Copy bytes both ways until each side closes its half.
fn pass(client: TcpStream, paperclip_port: u16) {
    // An accepted socket may keep the listener's nonblocking flag; the copies below block.
    if client.set_nonblocking(false).is_err() {
        return;
    }
    let Ok(server) = TcpStream::connect(("127.0.0.1", paperclip_port)) else {
        return;
    };
    let (Ok(mut client_in), Ok(mut server_out)) = (client.try_clone(), server.try_clone()) else {
        return;
    };

    let upload = thread::spawn(move || {
        let _ = io::copy(&mut client_in, &mut server_out);
        let _ = server_out.shutdown(Shutdown::Write);
    });
    let (mut server_in, mut client_out) = (server, client);
    let _ = io::copy(&mut server_in, &mut client_out);
    let _ = client_out.shutdown(Shutdown::Write);
    let _ = upload.join();
}
