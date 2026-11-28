//! HTTP `Range` reader.
//!
//! Pre-signed object-storage URLs (S3 and the like) usually exclude `HEAD`
//! from the signature, so the size is probed with a one-byte `GET`. A shared
//! [`ureq::Agent`] keeps connections alive across threads. When the URL
//! expires mid-run, an optional [`Refresh`] callback supplies a new one.

use std::io::Read;
use std::sync::RwLock;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::source::{check_bounds, ReadAt};

pub const USER_AGENT: &str = concat!("nx2/", env!("CARGO_PKG_VERSION"));
const ATTEMPTS: u32 = 4;

/// Produces a fresh URL when the current one stops working.
pub type Refresh = Box<dyn Fn() -> Result<String> + Send + Sync>;

pub struct HttpSource {
    agent: ureq::Agent,
    url: RwLock<String>,
    len: u64,
    refresh: Option<Refresh>,
}

impl HttpSource {
    pub fn open(url: impl Into<String>) -> Result<Self> {
        Self::open_with_refresh(url, None)
    }

    pub fn open_with_refresh(url: impl Into<String>, refresh: Option<Refresh>) -> Result<Self> {
        let agent = agent();
        let url = url.into();
        let len = probe_len(&agent, &url)?;
        Ok(Self {
            agent,
            url: RwLock::new(url),
            len,
            refresh,
        })
    }

    fn fetch(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let end = offset + buf.len() as u64 - 1;
        let url = self.url.read().unwrap().clone();
        let resp = self
            .agent
            .get(&url)
            .set("Range", &format!("bytes={offset}-{end}"))
            .call()
            .map_err(map_ureq)?;
        if resp.status() != 206 {
            return Err(Error::Http(format!(
                "expected 206 Partial Content, got {}",
                resp.status()
            )));
        }
        let mut reader = resp.into_reader();
        let mut done = 0;
        while done < buf.len() {
            let n = reader
                .read(&mut buf[done..])
                .map_err(|e| Error::Http(format!("body read failed: {e}")))?;
            if n == 0 {
                return Err(Error::ShortRead {
                    offset,
                    wanted: buf.len(),
                    got: done,
                });
            }
            done += n;
        }
        Ok(())
    }

    fn try_refresh(&self) -> bool {
        let Some(refresh) = &self.refresh else {
            return false;
        };
        match refresh() {
            Ok(url) => {
                *self.url.write().unwrap() = url;
                true
            }
            Err(_) => false,
        }
    }
}

impl ReadAt for HttpSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        check_bounds(self, offset, buf.len())?;
        let mut last = None;
        for attempt in 0..ATTEMPTS {
            match self.fetch(offset, buf) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let expired = matches!(&e, Error::Http(m) if m.starts_with("status 403"));
                    if expired && !self.try_refresh() {
                        return Err(e);
                    }
                    last = Some(e);
                    std::thread::sleep(Duration::from_millis(250 << attempt));
                }
            }
        }
        Err(last.expect("at least one attempt"))
    }

    fn describe(&self) -> String {
        let url = self.url.read().unwrap();
        let shown: String = url
            .split('?')
            .next()
            .unwrap_or_default()
            .chars()
            .take(80)
            .collect();
        shown
    }
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .max_idle_connections_per_host(32)
        .build()
}

fn probe_len(agent: &ureq::Agent, url: &str) -> Result<u64> {
    let resp = agent
        .get(url)
        .set("Range", "bytes=0-0")
        .call()
        .map_err(map_ureq)?;
    match resp.status() {
        206 => resp
            .header("Content-Range")
            .and_then(|v| v.rsplit('/').next())
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| Error::Http("206 response without a usable Content-Range".into())),
        200 => Err(Error::Http(
            "server ignored the Range header; random access is not possible".into(),
        )),
        s => Err(Error::Http(format!("status {s} while probing size"))),
    }
}

fn map_ureq(e: ureq::Error) -> Error {
    match e {
        ureq::Error::Status(code, _) => Error::Http(format!("status {code}")),
        ureq::Error::Transport(t) => Error::Http(t.to_string()),
    }
}
