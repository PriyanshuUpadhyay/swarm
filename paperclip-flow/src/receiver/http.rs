use crate::invalid;
use reqwest::Client;
use serde_json::Value;
use std::io;

const MAX_RESPONSE: usize = 64 * 1024;

pub(super) fn client() -> io::Result<Client> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| invalid("could not set up receiver HTTP client"))
}

pub(super) async fn response_json(response: &mut reqwest::Response) -> io::Result<Value> {
    let error = || invalid("receiver received an invalid peer response");
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| error())? {
        if chunk.len() > MAX_RESPONSE - body.len() {
            return Err(error());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| error())
}
