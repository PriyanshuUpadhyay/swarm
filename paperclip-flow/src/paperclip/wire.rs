//! The HTTP/1.1 response reader of the loopback Paperclip client.

use super::{CONTENT_LENGTH, NonJsonResponse, Response};
use crate::{invalid, time_left};
use serde_json::Value;
use std::{
    io::{self, BufRead, BufReader, Read},
    net::TcpStream,
    time::Instant,
};

const MAX_RESPONSE: usize = 4 * 1024 * 1024;

pub(super) struct DeadlineReader {
    pub(super) stream: TcpStream,
    pub(super) deadline: Instant,
}

impl Read for DeadlineReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(time_left(self.deadline)?))?;
        self.stream.read(buffer)
    }
}

pub(super) fn read_response(stream: impl Read) -> io::Result<(Response, Vec<String>)> {
    let mut reader = BufReader::new(stream.take((MAX_RESPONSE + 1) as u64));
    let status_line = line(&mut reader)?;
    let mut fields = status_line.split_ascii_whitespace();
    if !matches!(fields.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err(invalid("invalid Paperclip HTTP response"));
    }
    let status = fields
        .next()
        .and_then(|part| part.parse::<u16>().ok())
        .filter(|status| (200..600).contains(status))
        .ok_or_else(|| invalid("invalid Paperclip HTTP status"))?;
    let (length, chunked, cookies) = response_headers(&mut reader)?;

    let mut body = Vec::new();
    if status != 204 && status != 304 {
        if chunked {
            if length.is_some() {
                return Err(invalid("ambiguous Paperclip response length"));
            }
            read_chunks(&mut reader, &mut body)?;
        } else if let Some(length) = length {
            read_bytes(&mut reader, &mut body, length)?;
        } else {
            reader.read_to_end(&mut body)?;

            if reader.into_inner().limit() == 0 {
                return Err(invalid("Paperclip response too large"));
            }
        }
    }

    let body = if body.is_empty() {
        Value::Null
    } else if let Ok(body) = serde_json::from_slice(&body) {
        body
    } else if (200..300).contains(&status) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, NonJsonResponse));
    } else {
        Value::Null
    };
    Ok((Response { status, body }, cookies))
}

fn response_headers(reader: &mut impl BufRead) -> io::Result<(Option<usize>, bool, Vec<String>)> {
    let mut length = None;
    let mut chunked = false;
    let mut cookies = Vec::new();
    loop {
        let line = line(reader)?;
        if line.is_empty() {
            return Ok((length, chunked, cookies));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("invalid Paperclip response header"))?;

        if name.eq_ignore_ascii_case(CONTENT_LENGTH) {
            if length.is_some() {
                return Err(invalid("duplicate Paperclip Content-Length"));
            }
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| invalid("invalid Paperclip Content-Length"))?,
            );
        }

        if name.eq_ignore_ascii_case("set-cookie") {
            cookies.push(value.trim().to_owned());
        }

        if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.trim().eq_ignore_ascii_case("chunked") {
                return Err(invalid("unsupported Paperclip transfer encoding"));
            }
            chunked = true;
        }
    }
}

fn read_chunks(reader: &mut impl BufRead, body: &mut Vec<u8>) -> io::Result<()> {
    loop {
        let chunk = line(reader)?;
        let size = usize::from_str_radix(chunk.split(';').next().unwrap_or_default().trim(), 16)
            .map_err(|_| invalid("invalid Paperclip chunk size"))?;
        if size == 0 {
            return Ok(());
        }

        read_bytes(reader, body, size)?;
        if !line(reader)?.is_empty() {
            return Err(invalid("invalid Paperclip chunk ending"));
        }
    }
}

fn line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    let size = reader.take(8192).read_line(&mut line).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            invalid("could not read Paperclip response header")
        } else {
            error
        }
    })?;

    if size == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    line.truncate(
        line.strip_suffix("\r\n")
            .ok_or_else(|| invalid("invalid Paperclip response line"))?
            .len(),
    );
    Ok(line)
}

fn read_bytes(reader: &mut impl Read, buffer: &mut Vec<u8>, size: usize) -> io::Result<()> {
    let offset = buffer.len();
    if size > MAX_RESPONSE - offset {
        return Err(invalid("Paperclip response too large"));
    }
    buffer.resize(offset + size, 0);
    reader.read_exact(&mut buffer[offset..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_http_reply_is_a_closed_connection() {
        let Err(error) = read_response(&b""[..]) else {
            panic!("accepted empty HTTP response");
        };
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
