//! Downloads: a page fetched and decoded, whether a page is live, URLs grouped by host and
//! downloaded in parallel.
//!
//! Requests go through a transport: the network by default (ureq), or what `set_transport` gives
//! (canned responses in tests); a transport makes one GET or HEAD request. Around it, for both:
//! transient statuses retried with backoff (or as Retry-After asks), MAX_STATUS_RETRIES times, and
//! an SSL failure retried once without verification (INSECURE_SSL_FALLBACK). On the network: the
//! settings' user agents (one at random) and cookies (a Netscape cookie file before a fixed
//! cookie), at most MAX_REDIRECTS redirects, one read retry, the decoded body of a GET capped at
//! MAX_FILE_SIZE, and with SSRF_PROTECTION no connection to an address that is not public. A
//! SOCKS or HTTP proxy is taken from the `http_proxy` environment variable.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use crate::config::Config;
use crate::courlan::UrlStore;
use crate::decoding::{decode_content, decode_file};
use crate::pattern::Pattern;
use crate::settings::Options;

/// The user agent sent by default.
pub const USER_AGENT: &str = "trafilatura/2.4.0 (+https://github.com/adbar/trafilatura)";
/// The encodings the downloader decodes.
pub const ACCEPT_ENCODING: &str = "gzip,deflate,br,zstd";
/// The statuses retried (unofficial ones included).
pub const FORCE_STATUS: &[u16] = &[429, 499, 500, 502, 503, 504, 509, 520, 521, 522, 523, 524, 525, 526, 527, 530, 598];
/// The retries of a transient status, at most.
pub const MAX_STATUS_RETRIES: usize = 2;
/// The longest backoff and Retry-After wait, in seconds.
pub const MAX_BACKOFF: f64 = 30.0;

/// Request headers by name, in order.
pub type Headers = Vec<(String, String)>;

/// The headers sent by default.
pub fn default_headers() -> Headers {
    vec![("accept-encoding".to_owned(), ACCEPT_ENCODING.to_owned()), ("User-Agent".to_owned(), USER_AGENT.to_owned())]
}

fn set_header(headers: &mut Headers, name: &str, value: &str) {
    match headers.iter_mut().find(|(known, _)| known == name) {
        Some((_, existing)) => *existing = value.to_owned(),
        None => headers.push((name.to_owned(), value.to_owned())),
    }
}

/// What a request gave: the body, the status, the final URL (after redirects), the headers
/// (names in small letters) and, once decoded, the text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Response {
    pub data: Vec<u8>,
    pub headers: Option<Vec<(String, String)>>,
    pub html: Option<String>,
    pub status: u16,
    pub url: String,
}

impl Response {
    pub fn new(data: Vec<u8>, status: u16, url: &str) -> Response {
        Response { data, headers: None, html: None, status, url: url.to_owned() }
    }

    /// Keep the headers, their names in small letters.
    pub fn store_headers(&mut self, headers: impl IntoIterator<Item = (String, String)>) {
        self.headers = Some(headers.into_iter().map(|(name, value)| (name.to_lowercase(), value)).collect());
    }

    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_lowercase();
        self.headers.as_ref()?.iter().rev().find(|(known, _)| *known == name).map(|(_, value)| value.as_str())
    }

    /// Decode the body into `html` (when asked and there is one).
    pub fn decode_data(&mut self, decode: bool, max_size: Option<usize>) {
        if decode && !self.data.is_empty() {
            self.html = Some(decode_file(&self.data, max_size));
        }
    }
}

/// An SSL failure, worth a retry without verification.
#[derive(Debug)]
pub struct SslRetry(pub String);

/// Where requests go: one request each.
pub trait Transport: Send + Sync {
    /// The response to a GET, None on failure; an SSL failure with verification on is told apart.
    fn send(&self, url: &str, no_ssl: bool, config: &Config) -> Result<Option<Response>, SslRetry>;
    /// The response to a HEAD request without a body, as `send` (a redirect chain used up gives its
    /// last redirect).
    fn head(&self, url: &str, no_ssl: bool, config: &Config) -> Result<Option<Response>, SslRetry>;
    /// Wait between two requests to a site.
    fn pause(&self, seconds: f64) {
        if seconds > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(seconds));
        }
    }
}

/// The network. The waits before retries go to `nap` (a sleep unless another is given).
#[derive(Clone)]
pub struct Network {
    nap: Arc<dyn Fn(f64) + Send + Sync>,
}

impl Network {
    pub fn new() -> Network {
        Network::with_nap(|seconds| std::thread::sleep(Duration::from_secs_f64(seconds)))
    }

    /// The network with the waits before retries handed to `nap` (seconds).
    pub fn with_nap(nap: impl Fn(f64) + Send + Sync + 'static) -> Network {
        Network { nap: Arc::new(nap) }
    }
}

impl Default for Network {
    fn default() -> Self {
        Network::new()
    }
}

impl std::fmt::Debug for Network {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Network")
    }
}

static TRANSPORT: LazyLock<RwLock<Arc<dyn Transport>>> = LazyLock::new(|| RwLock::new(Arc::new(Network::new())));

/// Make `transport` the one requests go through; the one it replaces comes back.
pub fn set_transport(transport: Arc<dyn Transport>) -> Arc<dyn Transport> {
    std::mem::replace(&mut *TRANSPORT.write().unwrap_or_else(|poisoned| poisoned.into_inner()), transport)
}

fn transport() -> Arc<dyn Transport> {
    TRANSPORT.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// The polite wait between two requests to a site, through the transport in use.
pub fn pause(seconds: f64) {
    transport().pause(seconds);
}

/// The proxy requests go through, from the `http_proxy` environment variable.
fn proxy_url() -> Option<String> {
    std::env::var("http_proxy").ok().filter(|url| !url.is_empty())
}

/// Whether the SSRF guard applies: with a proxy, the address vetted would be the proxy's.
fn ssrf_active(config: &Config) -> bool {
    proxy_url().is_none() && config.get_bool("SSRF_PROTECTION").unwrap_or(true)
}

fn config_int(config: &Config, key: &str, default: i64) -> i64 {
    config.get_int(key).unwrap_or(default)
}

// ---- cookies ----

/// A cookie of a Netscape cookie file.
#[derive(Clone, Debug)]
struct Cookie {
    domain: String,
    path: String,
    secure: bool,
    expires: Option<i64>,
    name: String,
    value: Option<String>,
}

/// The cookies of each cookie file read, by file name.
type CookieFiles = Mutex<Vec<(String, Arc<Vec<Cookie>>)>>;

static COOKIE_FILES: LazyLock<CookieFiles> = LazyLock::new(|| Mutex::new(Vec::new()));

static NETSCAPE_MAGIC: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled("#( Netscape)? HTTP Cookie File"));

/// The cookies of a Netscape cookie file (session cookies kept), read once; the ones read before
/// a malformed line when there is one, none for a file that is missing or not of the format.
fn load_cookie_file(filename: &str) -> Arc<Vec<Cookie>> {
    let mut cache = COOKIE_FILES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, cookies)) = cache.iter().find(|(known, _)| known == filename) {
        return cookies.clone();
    }
    let mut cookies = Vec::new();
    // a missing or unreadable file: no cookies
    if let Ok(text) = std::fs::read_to_string(filename) {
        let mut lines = text.split_inclusive('\n');
        if lines.next().is_some_and(|magic| NETSCAPE_MAGIC.is_match(magic)) {
            for line in lines {
                let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
                let line = line.strip_suffix('\n').unwrap_or(line);
                let stripped = line.trim();
                if stripped.is_empty() || stripped.starts_with('#') || stripped.starts_with('$') {
                    continue;
                }
                let fields: Vec<&str> = line.split('\t').collect();
                let [domain, specified, path, secure, expires, name, value] = fields.as_slice() else { break };
                if (*specified == "TRUE") != domain.starts_with('.') {
                    break;
                }
                let expires = match *expires {
                    "" | "0" => None,
                    other => match other.parse::<i64>() {
                        Ok(seconds) => Some(seconds),
                        Err(_) => break,
                    },
                };
                let (name, value) = if name.is_empty() {
                    (value.to_string(), None)
                } else {
                    (name.to_string(), Some(value.to_string()))
                };
                cookies.push(Cookie {
                    domain: domain.to_string(),
                    path: path.to_string(),
                    secure: *secure == "TRUE",
                    expires,
                    name,
                    value,
                });
            }
        }
    }
    let cookies = Arc::new(cookies);
    cache.push((filename.to_owned(), cookies.clone()));
    if cache.len() > 4 {
        cache.remove(0);
    }
    cookies
}

/// The Cookie header the cookies give for a URL: the ones whose domain and path match, not
/// expired, secure ones over HTTPS only; the longest paths first.
fn cookie_header(cookies: &[Cookie], url: &str) -> Option<String> {
    let parts = crate::urls::split(url)?;
    let host = parts.hostname()?;
    let effective = if host.contains('.') { host.clone() } else { format!("{host}.local") };
    let request_path = if parts.path.is_empty() { "/".to_owned() } else { parts.path.clone() };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    let dotted = |domain: &str| if domain.starts_with('.') { domain.to_owned() } else { format!(".{domain}") };
    let mut matching: Vec<&Cookie> = cookies
        .iter()
        .filter(|cookie| {
            let dotdomain = dotted(&cookie.domain);
            let domain_ok = dotted(&host).ends_with(&dotdomain) || dotted(&effective).ends_with(&dotdomain);
            let path_ok = request_path == cookie.path
                || (request_path.starts_with(&cookie.path)
                    && (cookie.path.ends_with('/') || request_path[cookie.path.len()..].starts_with('/')));
            let secure_ok = !cookie.secure || matches!(parts.scheme.as_str(), "https" | "wss");
            let fresh = cookie.expires.is_none_or(|expires| expires > now);
            domain_ok && path_ok && secure_ok && fresh && format!(".{effective}").ends_with(&dotdomain)
        })
        .collect();
    matching.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
    let pairs: Vec<String> = matching
        .iter()
        .map(|cookie| match &cookie.value {
            Some(value) => format!("{}={value}", cookie.name),
            None => cookie.name.clone(),
        })
        .collect();
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

/// The headers of a request: the defaults, one of the settings' user agents at random, the
/// cookies of the cookie file that match the URL (else the settings' fixed cookie).
pub fn determine_headers(config: &Config, url: Option<&str>) -> Headers {
    let mut headers = default_headers();
    let agents = config.get_or_empty("USER_AGENTS").trim();
    if !agents.is_empty() {
        let lines: Vec<&str> = agents.lines().collect();
        let pick = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos()) as usize)
            % lines.len();
        set_header(&mut headers, "User-Agent", lines[pick]);
    }
    let cookiefile = config.get_or_empty("COOKIE_FILE").trim();
    if !cookiefile.is_empty() {
        if let Some(url) = url
            && let Some(cookie) = cookie_header(&load_cookie_file(cookiefile), url)
        {
            set_header(&mut headers, "Cookie", &cookie);
        }
    } else if let Some(cookie) = config.get("COOKIE").filter(|cookie| !cookie.is_empty()) {
        set_header(&mut headers, "Cookie", cookie);
    }
    headers
}

// ---- the network ----

/// Whether an address is public (IPv4-mapped and NAT64 IPv6 addresses taken as IPv4).
pub fn is_global(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => is_global_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped().or_else(|| nat64_ipv4(v6)) {
            Some(v4) => is_global_v4(v4),
            None => is_global_v6(v6),
        },
    }
}

/// The IPv4 destination of a NAT64 address: the last 32 bits under the well-known prefix
/// 64:ff9b::/96 (RFC 6052).
fn nat64_ipv4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    let octets = address.octets();
    (octets[..12] == [0, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0])
        .then(|| Ipv4Addr::new(octets[12], octets[13], octets[14], octets[15]))
}

fn in_v4(address: Ipv4Addr, network: [u8; 4], prefix: u32) -> bool {
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    u32::from(address) & mask == u32::from(Ipv4Addr::from(network)) & mask
}

fn is_global_v4(address: Ipv4Addr) -> bool {
    const PRIVATE: &[([u8; 4], u32)] = &[
        ([0, 0, 0, 0], 8),
        ([10, 0, 0, 0], 8),
        ([127, 0, 0, 0], 8),
        ([169, 254, 0, 0], 16),
        ([172, 16, 0, 0], 12),
        ([192, 0, 0, 0], 24),
        ([192, 0, 2, 0], 24),
        ([192, 168, 0, 0], 16),
        ([198, 18, 0, 0], 15),
        ([198, 51, 100, 0], 24),
        ([203, 0, 113, 0], 24),
        ([240, 0, 0, 0], 4),
        ([255, 255, 255, 255], 32),
        ([100, 64, 0, 0], 10),
    ];
    // 192.0.0.9 and 192.0.0.10 are global within 192.0.0.0/24
    if address == Ipv4Addr::new(192, 0, 0, 9) || address == Ipv4Addr::new(192, 0, 0, 10) {
        return true;
    }
    !PRIVATE.iter().any(|(network, prefix)| in_v4(address, *network, *prefix))
}

fn in_v6(address: Ipv6Addr, network: [u16; 8], prefix: u32) -> bool {
    let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
    u128::from(address) & mask == u128::from(Ipv6Addr::from(network)) & mask
}

fn is_global_v6(address: Ipv6Addr) -> bool {
    const PRIVATE: &[([u16; 8], u32)] = &[
        ([0, 0, 0, 0, 0, 0, 0, 1], 128),
        ([0, 0, 0, 0, 0, 0, 0, 0], 128),
        ([0, 0, 0, 0, 0, 0xffff, 0, 0], 96),
        ([0x64, 0xff9b, 1, 0, 0, 0, 0, 0], 48),
        ([0x100, 0, 0, 0, 0, 0, 0, 0], 64),
        ([0x2001, 0, 0, 0, 0, 0, 0, 0], 23),
        ([0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32),
        ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16),
        ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20),
        ([0xfc00, 0, 0, 0, 0, 0, 0, 0], 7),
        ([0xfe80, 0, 0, 0, 0, 0, 0, 0], 10),
    ];
    const GLOBAL_EXCEPTIONS: &[([u16; 8], u32)] = &[
        ([0x2001, 1, 0, 0, 0, 0, 0, 1], 128),
        ([0x2001, 1, 0, 0, 0, 0, 0, 2], 128),
        ([0x2001, 3, 0, 0, 0, 0, 0, 0], 32),
        ([0x2001, 4, 0x112, 0, 0, 0, 0, 0], 48),
        ([0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28),
        ([0x2001, 0x30, 0, 0, 0, 0, 0, 0], 28),
    ];
    if GLOBAL_EXCEPTIONS.iter().any(|(network, prefix)| in_v6(address, *network, *prefix)) {
        return true;
    }
    !PRIVATE.iter().any(|(network, prefix)| in_v6(address, *network, *prefix))
}

/// A resolver that keeps public addresses only.
#[derive(Debug, Default)]
struct PublicOnly(ureq::unversioned::resolver::DefaultResolver);

impl ureq::unversioned::resolver::Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let resolved = self.0.resolve(uri, config, timeout)?;
        let mut kept = self.empty();
        for address in resolved.iter().filter(|address| is_global(address.ip())) {
            kept.push(*address);
        }
        if kept.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(kept)
    }
}

/// An agent for the settings: certificate verification, the SSRF guard, the timeouts (to connect
/// and for each read and write), the proxy. Redirects are followed by `Network::exchange`.
fn agent(config: &Config, no_ssl: bool) -> ureq::Agent {
    let timeout = Duration::from_secs(config_int(config, "DOWNLOAD_TIMEOUT", 30).max(1) as u64);
    let tls = ureq::tls::TlsConfig::builder().disable_verification(no_ssl).build();
    let proxy = proxy_url().and_then(|url| ureq::Proxy::new(&url).ok());
    let built = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(timeout))
        .timeout_per_read(Some(timeout))
        .timeout_per_write(Some(timeout))
        .user_agent(ureq::config::AutoHeaderValue::None)
        .accept_encoding(ureq::config::AutoHeaderValue::None)
        .tls_config(tls)
        .proxy(proxy)
        .build();
    if ssrf_active(config) {
        ureq::Agent::with_parts(built, ureq::unversioned::transport::DefaultConnector::default(), PublicOnly::default())
    } else {
        ureq::Agent::new_with_config(built)
    }
}

/// Whether an error is a failure of the secure connection (rustls hands its errors over inside
/// I/O errors).
fn is_ssl_error(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => true,
        ureq::Error::Io(error) => error.get_ref().is_some_and(|inner| inner.downcast_ref::<rustls::Error>().is_some()),
        _ => false,
    }
}

/// What a retry is spent on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spent {
    /// No connection could be made (refused, unresolved, timed out): never retried.
    Connect,
    /// The connection failed once the request was sent (dropped, timed out waiting).
    Read,
    /// Another failure, such as a failed TLS handshake.
    Other,
    Redirect,
}

/// The retries left to a request, counted as urllib3's `Retry` counts them (no total): no
/// connect or other retry, one immediate read retry, MAX_REDIRECTS redirects. Statuses are
/// retried around the transport (`send_request`).
#[derive(Clone, Debug)]
struct Retries {
    connect: i64,
    read: i64,
    redirect: i64,
    other: i64,
}

impl Retries {
    fn new(config: &Config) -> Retries {
        Retries { connect: 0, read: 1, redirect: config_int(config, "MAX_REDIRECTS", 2), other: 0 }
    }

    /// Spend an attempt; whether retries are left.
    fn spend(&mut self, spent: Spent) -> bool {
        match spent {
            Spent::Connect => self.connect -= 1,
            Spent::Read => self.read -= 1,
            Spent::Other => self.other -= 1,
            Spent::Redirect => self.redirect -= 1,
        }
        // a count at 0 is not exhausted, one below is
        [self.connect, self.read, self.redirect, self.other]
            .into_iter()
            .filter(|count| *count != 0)
            .min()
            .is_none_or(|least| least >= 0)
    }
}

/// How a failed request counts: an error before the connection was made, one after the request
/// was sent, or another (the TLS handshake among them).
fn classify(error: &ureq::Error) -> Spent {
    use std::io::ErrorKind;
    use ureq::Timeout;
    match error {
        _ if is_ssl_error(error) => Spent::Other,
        ureq::Error::Timeout(Timeout::Resolve | Timeout::Connect)
        | ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::ConnectProxyFailed(_) => Spent::Connect,
        ureq::Error::Timeout(_) | ureq::Error::Protocol(_) | ureq::Error::LargeResponseHeader(..) => Spent::Read,
        ureq::Error::Io(error) => match error.kind() {
            ErrorKind::ConnectionRefused
            | ErrorKind::AddrNotAvailable
            | ErrorKind::AddrInUse
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkDown => Spent::Connect,
            _ => Spent::Read,
        },
        _ => Spent::Other,
    }
}

/// The seconds a Retry-After header asks for (a number of seconds or an HTTP date), at least 0
/// and at most MAX_BACKOFF; None for a value that is neither, or a number past Python's 4300
/// digits.
fn retry_after_seconds(value: &str) -> Option<f64> {
    let trimmed = value.trim_matches(crate::utils::py_isspace);
    let seconds = if !trimmed.is_empty() && trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        if trimmed.len() > 4300 {
            return None;
        }
        trimmed.parse::<f64>().ok()?
    } else {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_secs_f64());
        http_date_timestamp(value)? - now
    };
    Some(seconds.clamp(0.0, MAX_BACKOFF))
}

/// An integer as Python's `int` reads one: a sign, digits with single underscores between them.
fn plain_int(text: &str) -> Option<i128> {
    let (negative, digits) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let mut value: i128 = 0;
    for byte in digits.bytes().filter(|byte| *byte != b'_') {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.saturating_mul(10).saturating_add(i128::from(byte - b'0'));
    }
    Some(if negative { -value } else { value })
}

/// Days from 1970-01-01 to the first of the month (proleptic Gregorian calendar).
fn days_to_month(year: i128, month: i128) -> i128 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The POSIX timestamp of a date in the forms of RFC 5322 and its predecessors (Python's
/// `email.utils.parsedate_tz` with `mktime_tz`): a day name, the day, the month's name (either
/// first), the year (two digits from 1969 to 2068), the time and a zone (a name of the table or
/// an offset, UTC without one).
fn http_date_timestamp(value: &str) -> Option<f64> {
    const MONTHS: [&str; 24] = [
        "jan",
        "feb",
        "mar",
        "apr",
        "may",
        "jun",
        "jul",
        "aug",
        "sep",
        "oct",
        "nov",
        "dec",
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    const ZONES: [(&str, i128); 14] = [
        ("UT", 0),
        ("UTC", 0),
        ("GMT", 0),
        ("Z", 0),
        ("AST", -400),
        ("ADT", -300),
        ("EST", -500),
        ("EDT", -400),
        ("CST", -600),
        ("CDT", -500),
        ("MST", -700),
        ("MDT", -600),
        ("PST", -800),
        ("PDT", -700),
    ];
    // digits for Python's str.isdigit among the characters a header holds
    let is_digit = |c: char| c.is_ascii_digit() || matches!(c, '\u{b2}' | '\u{b3}' | '\u{b9}');
    let mut data: Vec<String> =
        value.split(crate::utils::py_isspace).filter(|part| !part.is_empty()).map(str::to_owned).collect();
    if data.is_empty() {
        return None;
    }
    if data[0].ends_with(',') || DAYS.contains(&data[0].to_lowercase().as_str()) {
        data.remove(0);
    } else if let Some(comma) = data[0].rfind(',') {
        data[0] = data[0][comma + 1..].to_owned();
    }
    if data.len() == 3 {
        // RFC 850
        let parts: Vec<String> = data[0].split('-').map(str::to_owned).collect();
        if parts.len() == 3 {
            data = parts.into_iter().chain(data[1..].iter().cloned()).collect();
        }
    }
    if data.len() == 4 {
        let last = data[3].clone();
        let sign = last.find('+').or_else(|| last.find('-'));
        match sign {
            Some(at) if at > 0 => {
                data.truncate(3);
                data.push(last[..at].to_owned());
                data.push(last[at..].to_owned());
            }
            _ => data.push(String::new()),
        }
    }
    if data.len() < 5 {
        return None;
    }
    let (mut dd, mut mm, mut yy, mut tm, mut tz) =
        (data[0].clone(), data[1].to_lowercase(), data[2].clone(), data[3].clone(), data[4].clone());
    if dd.is_empty() || mm.is_empty() || yy.is_empty() {
        return None;
    }
    if !MONTHS.contains(&mm.as_str()) {
        (dd, mm) = (mm, dd.to_lowercase());
        if !MONTHS.contains(&mm.as_str()) {
            return None;
        }
    }
    let mut month = MONTHS.iter().position(|name| *name == mm)? as i128 + 1;
    if month > 12 {
        month -= 12;
    }
    if dd.ends_with(',') {
        dd.pop();
    }
    if yy.find(':').is_some_and(|at| at > 0) {
        (yy, tm) = (tm, yy);
    }
    if yy.ends_with(',') {
        yy.pop();
        if yy.is_empty() {
            return None;
        }
    }
    if !yy.chars().next().is_some_and(is_digit) {
        (yy, tz) = (tz, yy);
    }
    if tm.ends_with(',') {
        tm.pop();
    }
    let mut fields: Vec<String> = tm.split(':').map(str::to_owned).collect();
    if fields.len() == 1 && fields[0].contains('.') {
        // some mailers separate the fields with dots
        fields = fields[0].split('.').map(str::to_owned).collect();
        if fields.len() == 2 {
            fields.push("0".to_owned());
        }
    } else if fields.len() == 2 {
        fields.push("0".to_owned());
    }
    if fields.len() != 3 {
        return None;
    }
    let mut year = plain_int(&yy)?;
    let day = plain_int(&dd)?;
    let (hours, minutes, seconds) = (plain_int(&fields[0])?, plain_int(&fields[1])?, plain_int(&fields[2])?);
    if year < 100 {
        year += if year > 68 { 1900 } else { 2000 };
    }
    let tz = tz.to_uppercase();
    let mut offset =
        ZONES.iter().find(|(name, _)| *name == tz).map(|(_, offset)| *offset).or_else(|| plain_int(&tz)).unwrap_or(0);
    if offset != 0 {
        let sign = offset.signum();
        offset = offset.abs();
        offset = sign * ((offset / 100) * 3600 + (offset % 100) * 60);
    }
    // the date of the first of the month must exist
    if !(1..=9999).contains(&year) {
        return None;
    }
    let days = days_to_month(year, month) + day - 1;
    let timestamp = ((days * 24 + hours) * 60 + minutes) * 60 + seconds - offset;
    Some(timestamp as f64)
}

/// Whether two URLs have the same scheme, host and port (the scheme's default port counting as
/// none).
fn is_same_host(url: &str, other: &str) -> bool {
    let origin = |url: &str| {
        let parts = crate::urls::split(url)?;
        let scheme = parts.scheme.to_lowercase();
        let host = parts.hostname()?;
        let hostport = parts.netloc.rsplit_once('@').map_or(parts.netloc.as_str(), |(_, hostport)| hostport);
        let port = crate::urls::split_port(hostport)
            .1
            .parse::<u32>()
            .ok()
            .filter(|port| !((scheme == "http" && *port == 80) || (scheme == "https" && *port == 443)));
        Some((scheme, host, port))
    };
    origin(url).is_some_and(|known| origin(other) == Some(known))
}

/// A component of a URL percent-encoded as urllib3 sends it: the bytes outside `allowed` and the
/// unreserved characters escaped, a '%' kept only when every '%' starts an escape (escapes in
/// capitals).
fn encode_invalid_chars(component: &str, allowed: &str) -> String {
    let bytes = component.as_bytes();
    let is_escape =
        |at: usize| bytes.len() > at + 2 && bytes[at + 1].is_ascii_hexdigit() && bytes[at + 2].is_ascii_hexdigit();
    let percents = bytes.iter().filter(|byte| **byte == b'%').count();
    let escapes = (0..bytes.len()).filter(|at| bytes[*at] == b'%' && is_escape(*at)).count();
    let encoded = percents == escapes;
    let mut out = String::with_capacity(component.len());
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if encoded && byte == b'%' {
            out.push('%');
            out.push_str(&component[at + 1..at + 3].to_uppercase());
            at += 3;
            continue;
        }
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || (byte < 128 && allowed.as_bytes().contains(&byte))
        {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
        at += 1;
    }
    out
}

/// The characters a path keeps as they are (sub-delims, ':', '@', '/'); a query and a fragment
/// keep '?' too.
const PATH_CHARS: &str = "!$&'()*+,;=:@/";
const QUERY_CHARS: &str = "!$&'()*+,;=:@/?";

/// The URL a request goes to, as urllib3 makes it: the dot segments of an HTTP path removed, the
/// path (a slash when empty) and the query percent-encoded, no fragment; and the request URI.
fn request_target(url: &str) -> (String, String) {
    let Some(parts) = crate::urls::split_components(url) else { return (url.to_owned(), "/".to_owned()) };
    let scheme = parts.scheme.clone().unwrap_or_default().to_lowercase();
    let mut path = parts.path.clone();
    if matches!(scheme.as_str(), "http" | "https" | "") && !path.is_empty() {
        path = crate::urls::remove_dot_segments(&path);
    }
    let mut path = encode_invalid_chars(&path, PATH_CHARS);
    if path.is_empty() {
        path.push('/');
    }
    let mut uri = path.clone();
    if let Some(query) = &parts.query {
        uri = format!("{uri}?{}", encode_invalid_chars(query, QUERY_CHARS));
    }
    let target = crate::urls::Components { path: String::new(), query: None, fragment: None, ..parts }.unsplit();
    (format!("{target}{uri}"), uri)
}

/// The headers not sent to another host after a redirect.
const DROPPED_ON_REDIRECT: [&str; 3] = ["cookie", "authorization", "proxy-authorization"];

/// The statuses that redirect when they give a location.
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];

/// How an exchange ended: the last response and the URL it came from (the last redirect's
/// target), a failed TLS handshake with verification on, or a failure.
enum Exchange {
    Answer(ureq::http::Response<ureq::Body>, String),
    Ssl(String),
    Failed,
}

impl Network {
    fn wait(&self, seconds: f64) {
        if seconds > 0.0 {
            (self.nap)(seconds);
        }
    }

    /// A GET (or HEAD) with redirects followed from the hop that sends them and failures retried
    /// as `retries` allows, at once. Retries running out on a redirect give the redirect with
    /// `keep_redirect`, a failure otherwise.
    fn exchange(
        &self,
        url: &str,
        head: bool,
        no_ssl: bool,
        config: &Config,
        mut retries: Retries,
        keep_redirect: bool,
    ) -> Exchange {
        let agent = agent(config, no_ssl);
        let mut headers = determine_headers(config, Some(url));
        let mut current = url.to_owned();
        let mut head = head;
        let mut redirected = false;
        loop {
            let (target, uri) = request_target(&current);
            let mut request = if head { agent.head(&target) } else { agent.get(&target) };
            for (name, value) in &headers {
                request = request.header(name.as_str(), value.as_str());
            }
            let response = match request.call() {
                Ok(response) => response,
                Err(error) => {
                    let spent = classify(&error);
                    if !retries.spend(spent) {
                        return if !no_ssl && is_ssl_error(&error) {
                            Exchange::Ssl(error.to_string())
                        } else {
                            Exchange::Failed
                        };
                    }
                    continue;
                }
            };
            let status = response.status().as_u16();
            let location = response
                .headers()
                .get("location")
                .map(|value| value.as_bytes().iter().map(|&byte| byte as char).collect::<String>())
                .filter(|location| !location.is_empty());
            if let Some(location) = location.filter(|_| REDIRECT_STATUSES.contains(&status)) {
                let target = crate::urls::join(&current, &location);
                if status == 303 {
                    head = false;
                }
                if !is_same_host(&current, &target) {
                    headers.retain(|(name, _)| !DROPPED_ON_REDIRECT.contains(&name.to_lowercase().as_str()));
                }
                if !retries.spend(Spent::Redirect) {
                    return if keep_redirect { Exchange::Answer(response, current) } else { Exchange::Failed };
                }
                current = target;
                redirected = true;
                continue;
            }
            // without a redirect, urllib3 gives the request URI, resolved against the URL
            let final_url = if redirected { current } else { crate::urls::join(&current, &uri) };
            return Exchange::Answer(response, final_url);
        }
    }
}

/// The headers of a response, as text.
fn header_list(response: &ureq::http::Response<ureq::Body>) -> Vec<(String, String)> {
    response
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().iter().map(|&byte| byte as char).collect()))
        .collect()
}

impl Transport for Network {
    fn send(&self, url: &str, no_ssl: bool, config: &Config) -> Result<Option<Response>, SslRetry> {
        let max_size = config_int(config, "MAX_FILE_SIZE", 20_000_000).max(0) as usize;
        let (mut response, final_url) = match self.exchange(url, false, no_ssl, config, Retries::new(config), false) {
            Exchange::Answer(response, final_url) => (response, final_url),
            Exchange::Ssl(error) => return Err(SslRetry(error)),
            Exchange::Failed => return Ok(None),
        };
        let status = response.status().as_u16();
        let header_list = header_list(&response);
        let encoding =
            response.headers().get("content-encoding").and_then(|value| value.to_str().ok()).map(str::to_owned);
        // the body read up to one byte past the cap, the cap applied to the decoded bytes
        let mut raw = Vec::new();
        let reader = response.body_mut().with_config().limit(max_size as u64 + 1).reader();
        if reader.take(max_size as u64 + 1).read_to_end(&mut raw).is_err() {
            return Ok(None);
        }
        let Some(data) =
            (raw.len() <= max_size).then_some(raw).and_then(|raw| decode_content(encoding.as_deref(), raw, max_size))
        else {
            return Ok(None);
        };
        let mut found = Response::new(data, status, &final_url);
        found.store_headers(header_list);
        Ok(Some(found))
    }

    fn head(&self, url: &str, no_ssl: bool, config: &Config) -> Result<Option<Response>, SslRetry> {
        // no body to read, MAX_FILE_SIZE does not apply; a 303 turns the request into a GET
        match self.exchange(url, true, no_ssl, config, Retries::new(config), true) {
            Exchange::Answer(response, final_url) => {
                let mut found = Response::new(Vec::new(), response.status().as_u16(), &final_url);
                found.store_headers(header_list(&response));
                Ok(Some(found))
            }
            Exchange::Ssl(error) => Err(SslRetry(error)),
            Exchange::Failed => Ok(None),
        }
    }

    fn pause(&self, seconds: f64) {
        self.wait(seconds);
    }
}

/// The wait before the next attempt: what Retry-After asks for, else the backoff; at most
/// MAX_BACKOFF.
fn retry_delay(response: &Response, backoff: f64) -> f64 {
    response.header("retry-after").and_then(retry_after_seconds).unwrap_or(backoff).min(MAX_BACKOFF)
}

/// A GET (or a HEAD request) through the transport: a transient status retried MAX_STATUS_RETRIES
/// times after a backoff (DOWNLOAD_TIMEOUT / 2 for a GET, 1 second for a HEAD request, doubled
/// each time) or the wait Retry-After asks for, the last status kept; an SSL failure retried
/// without verification unless INSECURE_SSL_FALLBACK is off.
pub fn send_request(
    transport: &dyn Transport,
    url: &str,
    no_ssl: bool,
    config: &Config,
    head: bool,
) -> Option<Response> {
    let backoff = if head { 1.0 } else { config_int(config, "DOWNLOAD_TIMEOUT", 30) as f64 / 2.0 };
    let mut response = None;
    for attempt in 0..=MAX_STATUS_RETRIES {
        let sent = if head { transport.head(url, no_ssl, config) } else { transport.send(url, no_ssl, config) };
        response = match sent {
            Ok(response) => response,
            // a transport refuses only with verification on: the unverified retry is the last one
            Err(SslRetry(_)) if no_ssl => return None,
            Err(SslRetry(_)) => {
                if !config.get_bool("INSECURE_SSL_FALLBACK").unwrap_or(true) {
                    return None;
                }
                return send_request(transport, url, true, config, head);
            }
        };
        match &response {
            Some(found) if FORCE_STATUS.contains(&found.status) && attempt < MAX_STATUS_RETRIES => {
                transport.pause(retry_delay(found, backoff * 2f64.powi(attempt as i32)));
            }
            _ => break,
        }
    }
    response
}

// ---- fetching ----

/// The response to a GET (`send_request`), decoded into `html` when asked; None on failure.
pub fn fetch_response(url: &str, decode: bool, no_ssl: bool, config: &Config) -> Option<Response> {
    let mut response = send_request(&*transport(), url, no_ssl, config, false)?;
    let max_size = config_int(config, "MAX_FILE_SIZE", 20_000_000).max(0) as usize;
    response.decode_data(decode, Some(max_size));
    Some(response)
}

/// Whether a response is one to keep: status 200, a length within the bounds.
pub fn is_suitable_response(url: &str, response: &Response, options: &Options) -> bool {
    if response.status != 200 {
        return false;
    }
    let length =
        response.html.as_ref().filter(|html| !html.is_empty()).map_or(response.data.len(), |html| html.chars().count());
    is_acceptable_length(length, options, Some(url))
}

/// Whether a document's length is within the options' bounds.
pub fn is_acceptable_length(length: usize, options: &Options, _url: Option<&str>) -> bool {
    if length < options.min_file_size {
        return false;
    }
    if length > options.max_file_size {
        return false;
    }
    true
}

/// A page downloaded and decoded, None when the download fails or the response is not one to
/// keep (the options' settings, else `config`).
pub fn fetch_url(url: &str, no_ssl: bool, config: &Config, options: Option<&Options>) -> Option<String> {
    let config = options.map_or(config, |options| &options.config);
    let response = fetch_response(url, true, no_ssl, config)?;
    if response.data.is_empty() {
        return None;
    }
    let owned;
    let options = match options {
        Some(options) => options,
        None => {
            owned = Options::with_config(config.clone());
            &owned
        }
    };
    if is_suitable_response(url, &response, options) { response.html } else { None }
}

/// Whether the page answers a HEAD request (`send_request`) with a status below 400.
pub fn is_live_page(url: &str, config: &Config) -> bool {
    send_request(&*transport(), url, false, config, true).is_some_and(|response| response.status < 400)
}

pub(crate) static URL_BLACKLIST: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"^https?://|/+$"));

/// The URLs not in the blacklist, compared without protocol and trailing slashes.
pub fn filter_blacklist(urls: &[String], blacklist: Option<&std::collections::HashSet<String>>) -> Vec<String> {
    let Some(blacklist) = blacklist.filter(|blacklist| !blacklist.is_empty()) else { return urls.to_vec() };
    let keys: std::collections::HashSet<String> =
        blacklist.iter().map(|entry| URL_BLACKLIST.replace_all(entry, "").into_owned()).collect();
    urls.iter().filter(|url| !keys.contains(URL_BLACKLIST.replace_all(url, "").as_ref())).cloned().collect()
}

/// The input URLs (each once, not blacklisted, holding one of the filters' texts) added to a store
/// of URLs by host (a new one unless given).
pub fn add_to_compressed_dict(
    inputlist: &[String],
    blacklist: Option<&std::collections::HashSet<String>>,
    url_filter: Option<&[String]>,
    url_store: Option<UrlStore>,
    compression: bool,
) -> UrlStore {
    let store = url_store.unwrap_or_else(|| UrlStore::new(compression, None, false, true));
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<String> = inputlist.iter().filter(|url| seen.insert(url.as_str())).cloned().collect();
    let mut kept = filter_blacklist(&unique, blacklist);
    if let Some(filters) = url_filter.filter(|filters| !filters.is_empty()) {
        kept.retain(|url| filters.iter().any(|filter| url.contains(filter.as_str())));
    }
    store.add_urls(&kept, &[], false);
    store
}

/// URLs to download now, host by host, waiting `sleep_time` seconds between rounds until there
/// are some or the store is done.
pub fn load_download_buffer(url_store: &UrlStore, sleep_time: f64) -> Vec<String> {
    loop {
        let bufferlist = url_store.get_download_urls(sleep_time, 100_000);
        if !bufferlist.is_empty() || url_store.done() {
            return bufferlist;
        }
        pause(sleep_time);
    }
}

/// Each URL with what `worker` makes of it, the work spread over `threads` threads, in the order
/// the results come.
fn buffered<T: Send>(bufferlist: &[String], threads: usize, worker: impl Fn(&str) -> T + Sync) -> Vec<(String, T)> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(bufferlist.len()));
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(url) = bufferlist.get(index) else { break };
                    let result = worker(url);
                    results.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((url.clone(), result));
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The URLs downloaded on `threads` threads, each with its text (see `fetch_url`).
pub fn buffered_downloads(
    bufferlist: &[String],
    threads: usize,
    options: Option<&Options>,
) -> Vec<(String, Option<String>)> {
    let config = options.map_or_else(Config::default, |options| options.config.clone());
    buffered(bufferlist, threads, |url| fetch_url(url, false, &config, options))
}

/// The URLs downloaded on `threads` threads, each with its whole response.
pub fn buffered_response_downloads(
    bufferlist: &[String],
    threads: usize,
    options: Option<&Options>,
) -> Vec<(String, Option<Response>)> {
    let config = options.map_or_else(Config::default, |options| options.config.clone());
    buffered(bufferlist, threads, |url| fetch_response(url, false, false, &config))
}

/// The headers of the last response in raw header bytes (a redirect chain's earlier ones left
/// out), later names winning.
pub fn parse_curl_headers(raw: &[u8]) -> HashMap<String, String> {
    let text: String = raw.iter().map(|byte| *byte as char).collect();
    let mut headers = HashMap::new();
    for line in crate::utils::split_lines(&text) {
        if line.starts_with("HTTP/") {
            headers.clear();
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_owned(), value.trim().to_owned());
        }
    }
    headers
}

#[cfg(test)]
mod tests;
