//! Encore's one HTTP client for Spotify: the Web API, signing in, covers.
//!
//! One agent for the whole app, so connections to a host stay open and
//! are reused: a cover or a page after the first costs no new TLS
//! handshake, which on a TV box is most of a small request's time.
//! (Soloist's download goes through Matte's client, for its ETag cache;
//! the pairing relay's long poll has its own agent, for its long reads.)

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

/// What went wrong with a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The server answered with this status (not 2xx).
    Status(u16),
    /// No answer: unreachable, refused, timed out, cut off.
    Network(String),
    /// More than the limit asked for.
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Status(s) => write!(f, "the server answered {s}"),
            Error::Network(why) => write!(f, "no answer: {why}"),
            Error::TooLarge => write!(f, "the answer was too large"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ureq::Error> for Error {
    fn from(err: ureq::Error) -> Self {
        match err {
            ureq::Error::Status(code, _) => Error::Status(code),
            ureq::Error::Transport(t) => Error::Network(t.to_string()),
        }
    }
}

/// The body of a request.
pub enum Body<'a> {
    None,
    Json(&'a str),
    Form(&'a [(&'a str, &'a str)]),
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .max_idle_connections_per_host(8)
            .redirect_auth_headers(ureq::RedirectAuthHeaders::SameHost)
            .user_agent(concat!("tvos-encore/", env!("CARGO_PKG_VERSION")))
            .build()
    })
}

/// GET; at most `limit` bytes.
pub fn get(url: &str, bearer: Option<&str>, limit: u64) -> Result<Vec<u8>, Error> {
    request("GET", url, bearer, Body::None, limit)
}

/// Any method, with a body or none; at most `limit` bytes back.
pub fn request(method: &str, url: &str, bearer: Option<&str>, body: Body, limit: u64) -> Result<Vec<u8>, Error> {
    let mut r = agent().request(method, url).set("Accept", "application/json");
    if let Some(token) = bearer {
        r = r.set("Authorization", &format!("Bearer {token}"));
    }
    let response = match body {
        Body::None => r.set("Content-Length", "0").call(),
        Body::Json(json) => r.set("Content-Type", "application/json").send_string(json),
        Body::Form(fields) => r.send_form(fields),
    }?;
    let mut out = Vec::new();
    response.into_reader().take(limit + 1).read_to_end(&mut out).map_err(|e| Error::Network(e.to_string()))?;
    if out.len() as u64 > limit {
        return Err(Error::TooLarge);
    }
    Ok(out)
}
