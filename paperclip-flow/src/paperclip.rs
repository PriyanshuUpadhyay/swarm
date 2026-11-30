use serde_json::Value;
use std::io;

pub struct Client;

pub struct Response {
    pub status: u16,
    pub body: Value,
}

impl Response {
    pub fn require_success(self) -> io::Result<Value> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(io::Error::other(format!("Paperclip returned HTTP {}", self.status)))
        }
    }
}

impl Client {
    pub fn new(_api_url: &str, _key: Option<&str>, _run_id: Option<&str>) -> io::Result<Self> {
        Ok(Self)
    }

    pub fn request(
        &self,
        _method: &str,
        _path: &str,
        _body: Option<&Value>,
        _headers: &[(&str, &str)],
    ) -> io::Result<Response> {
        Err(io::Error::other("not implemented"))
    }

    pub fn issue_for_run(&self, _run_id: &str) -> io::Result<String> {
        Err(io::Error::other("not implemented"))
    }

    pub fn set_status(&self, _issue_id: &str, _status: &str) -> io::Result<()> {
        Err(io::Error::other("not implemented"))
    }

    pub fn comment(&self, _issue_id: &str, _body: &str) -> io::Result<()> {
        Err(io::Error::other("not implemented"))
    }

    pub fn free(&self, _issue_id: &str, _agent_id: &str) -> io::Result<()> {
        Err(io::Error::other("not implemented"))
    }
}

pub fn path_id(_id: &str) -> io::Result<&str> {
    Err(io::Error::other("not implemented"))
}
