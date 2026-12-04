//! The two HTTP calls the store makes, behind a trait so tests never touch the network.

use std::io::{Read as _, Write};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    NotModified,
    Ok { body: Vec<u8>, etag: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// No answer: no network, refused, reset, or timed out.
    Unreachable(String),
    Status(u16),
    /// The body arrived but could not be written locally.
    Local(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Unreachable(e) => write!(f, "unreachable: {e}"),
            HttpError::Status(code) => write!(f, "HTTP {code}"),
            HttpError::Local(e) => write!(f, "cannot write the download: {e}"),
        }
    }
}

pub trait Http: Send + Sync {
    fn get(&self, url: &str, if_none_match: Option<&str>) -> Result<Fetched, HttpError>;

    /// Streams the body into `out`, reporting the running byte count.
    fn download(
        &self,
        url: &str,
        out: &mut dyn Write,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<(), HttpError>;
}

pub struct Ureq {
    api: ureq::Agent,
    files: ureq::Agent,
}

impl Default for Ureq {
    fn default() -> Self {
        let agent = |body: Option<Duration>| -> ureq::Agent {
            ureq::Agent::config_builder()
                .user_agent("beamarium")
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_recv_response(Some(Duration::from_secs(30)))
                .timeout_recv_body(body)
                .build()
                .into()
        };
        Ureq {
            api: agent(Some(Duration::from_secs(30))),
            files: agent(None),
        }
    }
}

fn unreachable(e: impl std::fmt::Display) -> HttpError {
    HttpError::Unreachable(e.to_string())
}

impl Http for Ureq {
    fn get(&self, url: &str, if_none_match: Option<&str>) -> Result<Fetched, HttpError> {
        let mut request = self
            .api
            .get(url)
            .header("Accept", "application/vnd.github+json");
        if let Some(tag) = if_none_match {
            request = request.header("If-None-Match", tag);
        }
        let mut response = request.call().map_err(unreachable)?;
        match response.status().as_u16() {
            304 => Ok(Fetched::NotModified),
            200 => {
                let etag = response
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let body = response.body_mut().read_to_vec().map_err(unreachable)?;
                Ok(Fetched::Ok { body, etag })
            }
            code => Err(HttpError::Status(code)),
        }
    }

    fn download(
        &self,
        url: &str,
        out: &mut dyn Write,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<(), HttpError> {
        let mut response = self.files.get(url).call().map_err(unreachable)?;
        if response.status().as_u16() != 200 {
            return Err(HttpError::Status(response.status().as_u16()));
        }
        let mut reader = response.body_mut().as_reader();
        let mut buf = vec![0u8; 256 << 10];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(unreachable)?;
            if n == 0 {
                return Ok(());
            }
            out.write_all(&buf[..n])
                .map_err(|e| HttpError::Local(e.to_string()))?;
            total += n as u64;
            on_bytes(total);
        }
    }
}
