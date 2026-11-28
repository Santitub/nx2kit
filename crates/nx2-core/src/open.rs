//! Turns user input (a path, a URL, RAR volumes) into a readable NUP
//! source. Other kinds of input can be added with [`add_resolver`].

use std::path::Path;
use std::sync::{Arc, RwLock};

use crate::error::{Error, Result};
use crate::http::HttpSource;
use crate::nup::{Nup, MAGIC};
use crate::rar;
use crate::source::{LocalFile, ReadAt};

pub type DynSource = Arc<dyn ReadAt>;

/// How the input was interpreted, for display.
#[derive(Debug, Clone)]
pub enum Origin {
    Local(String),
    Url(String),
    /// A file reached through a [`Resolver`] (`service` names it).
    Remote {
        service: &'static str,
        file: String,
    },
    Rar {
        volumes: usize,
    },
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Origin::Local(p) => write!(f, "{p}"),
            Origin::Url(u) => write!(f, "{u} (HTTP ranges)"),
            Origin::Remote { service, file } => write!(f, "{file} ({service}, HTTP ranges)"),
            Origin::Rar { volumes } => write!(f, "{volumes} RAR volume(s), stored entry"),
        }
    }
}

pub struct Opened {
    pub nup: Nup<DynSource>,
    pub origin: Origin,
}

/// A kind of input beyond paths and URLs, such as the links of a file
/// sharing service.
pub trait Resolver: Send + Sync {
    /// Whether `input` is for this resolver.
    fn handles(&self, input: &str) -> bool;
    /// The package (a NUP or a RAR volume) behind `input`.
    fn open_one(&self, input: &str) -> Result<(DynSource, Origin)>;
    /// Every file behind `input`, with its name.
    fn open_files(&self, input: &str) -> Result<Vec<(String, DynSource)>>;
}

static RESOLVERS: RwLock<Vec<Box<dyn Resolver>>> = RwLock::new(Vec::new());

/// Adds a kind of input, tried before paths and URLs.
pub fn add_resolver(r: Box<dyn Resolver>) {
    RESOLVERS.write().unwrap_or_else(|e| e.into_inner()).push(r);
}

/// Runs `f` with the resolver of `input`, if one handles it.
fn with_resolver<T>(input: &str, f: impl FnOnce(&dyn Resolver) -> T) -> Option<T> {
    let all = RESOLVERS.read().unwrap_or_else(|e| e.into_inner());
    all.iter().find(|r| r.handles(input)).map(|r| f(r.as_ref()))
}

/// Opens an input of any type as named byte sources: every file behind a
/// resolver's input, or the single file behind a URL or local path.
pub fn open_files(input: &str) -> Result<Vec<(String, DynSource)>> {
    if let Some(r) = with_resolver(input, |r| r.open_files(input)) {
        return r;
    }
    let name = input
        .split(['?', '#'])
        .next()
        .unwrap_or(input)
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(input)
        .to_string();
    Ok(vec![(name, open_one(input)?.0)])
}

/// Opens one input as a byte source, without interpreting the content.
fn open_one(input: &str) -> Result<(DynSource, Origin)> {
    if let Some(r) = with_resolver(input, |r| r.open_one(input)) {
        return r;
    }
    if input.starts_with("http://") || input.starts_with("https://") {
        return Ok((
            Arc::new(HttpSource::open(input)?),
            Origin::Url(input.to_string()),
        ));
    }
    if !Path::new(input).exists() {
        return Err(Error::Other(format!("{input}: no such file")));
    }
    Ok((
        Arc::new(LocalFile::open(input)?),
        Origin::Local(input.to_string()),
    ))
}

/// Opens a NUP from one input, or from several RAR volumes given in order.
pub fn open(inputs: &[String]) -> Result<Opened> {
    let [first, rest @ ..] = inputs else {
        return Err(Error::Other("no input given".into()));
    };
    let (src, origin) = open_one(first)?;
    let magic = src.read_vec(0, 8.min(src.len() as usize))?;

    if magic.starts_with(MAGIC) && rest.is_empty() {
        return Ok(Opened {
            nup: Nup::open(src)?,
            origin,
        });
    }
    if magic.starts_with(b"Rar!") {
        let mut volumes: Vec<Box<dyn ReadAt>> = vec![Box::new(src)];
        for input in rest {
            volumes.push(Box::new(open_one(input)?.0));
        }
        let count = volumes.len();
        let joined: DynSource = Arc::new(rar::open_volumes(volumes)?);
        return Ok(Opened {
            nup: Nup::open(joined)?,
            origin: Origin::Rar { volumes: count },
        });
    }
    if !rest.is_empty() {
        return Err(Error::Other(
            "several inputs are only accepted as RAR volumes".into(),
        ));
    }
    Err(Error::InvalidNup(format!(
        "{origin}: neither a NUP nor a RAR5 volume"
    )))
}
