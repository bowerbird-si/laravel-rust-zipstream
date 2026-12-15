use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Once},
    time::Duration,
};

use futures_util::{StreamExt, stream};
use reqwest::{
    Method, Response, StatusCode,
    dns::{Name, Resolve, Resolving},
    header,
};
use tokio::time::{Instant, timeout, timeout_at};
use url::{Host, Url};

use crate::{SourceStream, ZipStreamAdapterError as Error, ZipStreamError};

/// Network access and resource limits for PHP's `HttpFile`.
///
/// ```
/// use laravel_rust_zipstream::RemoteFetchPolicy;
/// let policy = RemoteFetchPolicy::default().enabled(true).allowed_hosts(vec!["files.example.com".into()]);
/// assert!(policy.enabled);
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RemoteFetchPolicy {
    /// Opt in to fetching PHP's `HttpFile` sources.
    pub enabled: bool,
    /// Permit cleartext HTTP for PHP's `HttpFile`.
    pub allow_http: bool,
    /// Exact hostnames or subdomain suffixes prefixed with a dot.
    pub allowed_hosts: Vec<String>,
    /// Additional destination addresses to reject, including their IPv4-mapped forms.
    pub denied_ips: Vec<IpAddr>,
    /// DNS and TCP/TLS connection timeout.
    pub connect_timeout: Duration,
    /// Idle read timeout.
    pub read_timeout: Duration,
    /// Maximum number of redirects.
    pub max_redirects: usize,
    /// Maximum number of response body bytes.
    pub max_response_bytes: Option<u64>,
}

impl Default for RemoteFetchPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_http: false,
            allowed_hosts: Vec::new(),
            denied_ips: Vec::new(),
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(30),
            max_redirects: 5,
            max_response_bytes: None,
        }
    }
}

impl RemoteFetchPolicy {
    /// Opts in to PHP's `HttpFile`.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Allows cleartext HTTP for PHP's `HttpFile`.
    pub fn allow_http(mut self, allow_http: bool) -> Self {
        self.allow_http = allow_http;
        self
    }

    /// Sets the website allowlist for PHP's `HttpFile`.
    pub fn allowed_hosts(mut self, allowed_hosts: Vec<String>) -> Self {
        self.allowed_hosts = allowed_hosts;
        self
    }

    /// Blocks additional addresses for PHP's `HttpFile`, even if they are publicly routable.
    ///
    /// ```
    /// use laravel_rust_zipstream::{RemoteFetchPolicy, validate_remote_url};
    /// let policy = RemoteFetchPolicy::default().enabled(true).denied_ips(vec!["8.8.8.8".parse()?]);
    /// assert!(validate_remote_url("https://8.8.8.8/file", &policy).is_err());
    /// # Ok::<(), std::net::AddrParseError>(())
    /// ```
    pub fn denied_ips(mut self, denied_ips: Vec<IpAddr>) -> Self {
        self.denied_ips = denied_ips;
        self
    }

    fn check_address(&self, ip: IpAddr) -> Result<(), Error> {
        if !is_public_ip(ip) {
            return Err(blocked("address is not public"));
        }
        let ip = ip.to_canonical();
        if self.denied_ips.iter().any(|denied| denied.to_canonical() == ip) {
            return Err(blocked("address is denied by policy"));
        }
        Ok(())
    }

    /// Sets the DNS and connection timeout for PHP's `HttpFile`.
    pub fn connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self
    }

    /// Sets the idle read timeout for PHP's `HttpFile`.
    pub fn read_timeout(mut self, read_timeout: Duration) -> Self {
        self.read_timeout = read_timeout;
        self
    }

    /// Sets the redirect limit for PHP's `HttpFile`.
    pub fn max_redirects(mut self, max_redirects: usize) -> Self {
        self.max_redirects = max_redirects;
        self
    }

    /// Sets the response byte limit for PHP's `HttpFile`.
    pub fn max_response_bytes(mut self, max_response_bytes: Option<u64>) -> Self {
        self.max_response_bytes = max_response_bytes;
        self
    }
}

/// Checks whether PHP's `HttpFile` adapter permits a destination IP address.
///
/// ```
/// use std::net::{IpAddr, Ipv4Addr};
/// assert!(!laravel_rust_zipstream::is_public_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
/// ```
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_ipv4(ip),
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_public_ipv4(mapped);
            }
            // Accept only global unicast space and exclude special-purpose prefixes inside it.
            let [first, second, ..] = ip.segments();
            first & 0xe000 == 0x2000
                && !(first == 0x2001 && (second < 0x0200 || second == 0x0db8))
                && first != 0x2002
                && first != 0x3fff
        }
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    !matches!(
        ip.octets(),
        [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [168, 63, 129, 16]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}

/// Parses a PHP `HttpFile` URL and checks its scheme, credentials, hostname and literal IP.
/// The fetcher also checks every resolved address before connecting.
///
/// ```
/// use laravel_rust_zipstream::{RemoteFetchPolicy, validate_remote_url};
/// assert!(validate_remote_url("https://example.com/archive.txt", &RemoteFetchPolicy::default()).is_err());
/// ```
pub fn validate_remote_url(raw: &str, policy: &RemoteFetchPolicy) -> Result<Url, Error> {
    if !policy.enabled {
        return Err(Error::RemoteFetchingDisabled);
    }
    let mut url = Url::parse(raw).map_err(|_| blocked("invalid URL"))?;
    if !(url.scheme() == "https" || policy.allow_http && url.scheme() == "http") {
        return Err(blocked("scheme is not allowed"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(blocked("credentials are not allowed"));
    }
    let host = url.host().ok_or_else(|| blocked("missing hostname"))?;
    let (host_name, literal) = match host {
        Host::Domain(name) => (name.trim_end_matches('.').to_ascii_lowercase(), None),
        Host::Ipv4(ip) => (ip.to_string(), Some(ip.into())),
        Host::Ipv6(ip) => (ip.to_string(), Some(ip.into())),
    };
    if host_name.is_empty() {
        return Err(blocked("missing hostname"));
    }
    if let Some(ip) = literal {
        policy.check_address(ip)?;
    }
    if !policy.allowed_hosts.is_empty()
        && !policy.allowed_hosts.iter().any(|entry| {
            let entry = entry.trim().trim_end_matches('.').to_ascii_lowercase();
            if entry.starts_with('.') {
                host_name
                    .strip_suffix(&entry)
                    .is_some_and(|prefix| !prefix.is_empty())
            } else {
                host_name == entry
            }
        })
    {
        return Err(blocked("hostname is not allowlisted"));
    }
    url.set_fragment(None);
    Ok(url)
}

fn blocked(reason: &'static str) -> Error {
    Error::SsrfBlocked { reason }
}

fn failed(reason: &'static str) -> Error {
    Error::RemoteFetchFailed { reason }
}

async fn resolve_and_validate(url: &Url, policy: &RemoteFetchPolicy) -> Result<Vec<SocketAddr>, Error> {
    let host = url.host().ok_or_else(|| blocked("missing hostname"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| blocked("missing port"))?;
    let resolved = match host {
        Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Domain(host) => timeout(policy.connect_timeout, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| failed("DNS lookup timed out"))?
            .map_err(|_| failed("DNS lookup failed"))?
            .collect(),
    };
    checked_addresses(resolved, policy)
}

fn checked_addresses(
    resolved: Vec<SocketAddr>,
    policy: &RemoteFetchPolicy,
) -> Result<Vec<SocketAddr>, Error> {
    if resolved.is_empty() {
        return Err(failed("DNS lookup returned no addresses"));
    }
    for address in &resolved {
        policy.check_address(address.ip())?;
    }
    Ok(resolved)
}

fn deadline(policy: &RemoteFetchPolicy) -> Result<Instant, Error> {
    Instant::now()
        .checked_add(policy.connect_timeout.saturating_add(policy.read_timeout))
        .ok_or_else(|| failed("remote timeout is out of range"))
}

struct PinnedOnly;

impl Resolve for PinnedOnly {
    fn resolve(&self, _: Name) -> Resolving {
        Box::pin(async { Err(std::io::Error::other("no pinned address for this hostname").into()) })
    }
}

async fn request_pinned(url: &Url, method: Method, policy: &RemoteFetchPolicy) -> Result<Response, Error> {
    let addresses = resolve_and_validate(url, policy).await?;
    static PROVIDER: Once = Once::new();
    PROVIDER.call_once(|| {
        // Match the framework's ring provider when the host has not selected one.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });

    // A proxy could resolve the hostname independently of the validated addresses.
    // Keep transfer bytes and Content-Length consistent even if the host enables reqwest decoders.
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(PinnedOnly))
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .connect_timeout(policy.connect_timeout)
        .read_timeout(policy.read_timeout);
    if let Some(Host::Domain(host)) = url.host() {
        builder = builder.resolve_to_addrs(host, &addresses);
    }
    let client = builder.build().map_err(|_| failed("HTTP client setup failed"))?;
    client
        .request(method, url.clone())
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| failed("HTTP request failed"))
}

async fn fetch(
    raw: &str,
    method: Method,
    policy: &RemoteFetchPolicy,
    mut request: impl AsyncFnMut(&Url, Method, &RemoteFetchPolicy) -> Result<Response, Error>,
) -> Result<Response, Error> {
    let mut url = validate_remote_url(raw, policy)?;
    for redirects in 0..=policy.max_redirects {
        let response = request(&url, method.clone(), policy).await?;
        let status = response.status();
        if matches!(
            status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        ) {
            if redirects == policy.max_redirects {
                return Err(Error::TooManyRedirects { max: redirects });
            }
            url = redirect_target(&url, &response, policy)?;
        } else if status.is_success() {
            return Ok(response);
        } else {
            return Err(Error::RemoteHttpStatus {
                status: status.as_u16(),
            });
        }
    }
    Err(Error::TooManyRedirects {
        max: policy.max_redirects,
    })
}

fn redirect_target(url: &Url, response: &Response, policy: &RemoteFetchPolicy) -> Result<Url, Error> {
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|location| location.to_str().ok())
        .ok_or_else(|| failed("missing or invalid redirect location"))?;
    let target = url
        .join(location)
        .map_err(|_| failed("invalid redirect location"))?;
    validate_remote_url(target.as_str(), policy)
}

fn content_length(response: &Response) -> Option<u64> {
    response
        .headers()
        .get(header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

pub(crate) async fn head_content_length(raw: &str, policy: &RemoteFetchPolicy) -> Result<Option<u64>, Error> {
    let response = timeout_at(
        deadline(policy)?,
        fetch(raw, Method::HEAD, policy, request_pinned),
    )
    .await
    .map_err(|_| failed("remote response timed out"))??;
    let size = content_length(&response);
    if let Some(size) = size {
        check_response_size(size, policy.max_response_bytes)?;
    }
    Ok(size)
}

pub(crate) async fn open_remote_stream(
    raw: &str,
    policy: &RemoteFetchPolicy,
    max_bytes: Option<u64>,
) -> Result<SourceStream, Error> {
    let deadline = deadline(policy)?;
    let response = timeout_at(deadline, fetch(raw, Method::GET, policy, request_pinned))
        .await
        .map_err(|_| failed("remote response timed out"))??;
    let max = max_bytes.into_iter().chain(policy.max_response_bytes).min();
    response_stream(response, deadline, max)
}

fn response_stream(response: Response, deadline: Instant, max: Option<u64>) -> Result<SourceStream, Error> {
    if let Some(size) = content_length(&response) {
        check_response_size(size, max)?;
    }
    Ok(Box::pin(stream::try_unfold(
        (Box::pin(response.bytes_stream()), 0_u64),
        move |(mut body, seen)| async move {
            let chunk = timeout_at(deadline, body.next())
                .await
                .map_err(|_| failed("remote response timed out"))?;
            let Some(chunk) = chunk else { return Ok(None) };
            let chunk = chunk.map_err(|_| failed("remote response body failed"))?;
            let seen = seen
                .checked_add(chunk.len() as u64)
                .ok_or(ZipStreamError::Overflow {
                    context: "remote response size",
                })?;
            check_response_size(seen, max)?;
            Ok(Some((chunk, (body, seen))))
        },
    )))
}

fn check_response_size(size: u64, max: Option<u64>) -> Result<(), Error> {
    if let Some(max) = max
        && size > max
    {
        return Err(ZipStreamError::LimitExceeded {
            limit: "remote response bytes",
            max,
        }
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::http;
    use bytes::Bytes;

    use super::*;

    #[test]
    fn rejects_dns_answers_with_any_non_public_address() -> Result<(), std::net::AddrParseError> {
        let public: SocketAddr = "8.8.8.8:443".parse()?;
        let private: SocketAddr = "127.0.0.1:443".parse()?;
        assert!(checked_addresses(Vec::new(), &RemoteFetchPolicy::default()).is_err());
        assert_eq!(
            checked_addresses(vec![public], &RemoteFetchPolicy::default()).ok(),
            Some(vec![public])
        );
        assert!(matches!(
            checked_addresses(vec![public, private], &RemoteFetchPolicy::default()),
            Err(Error::SsrfBlocked { .. })
        ));
        Ok(())
    }

    #[test]
    fn rejects_custom_denied_addresses_in_literals_and_dns() -> Result<(), std::net::AddrParseError> {
        let policy = RemoteFetchPolicy::default()
            .enabled(true)
            .denied_ips(vec!["8.8.8.8".parse()?, "2606:4700::1111".parse()?]);
        for url in [
            "https://8.8.8.8/file",
            "https://[::ffff:8.8.8.8]/file",
            "https://[2606:4700::1111]/file",
        ] {
            assert!(matches!(
                validate_remote_url(url, &policy),
                Err(Error::SsrfBlocked { .. })
            ));
        }
        let allowed = "1.1.1.1:443".parse()?;
        for blocked in ["8.8.8.8:443", "[::ffff:8.8.8.8]:443", "[2606:4700::1111]:443"] {
            assert!(matches!(
                checked_addresses(vec![allowed, blocked.parse()?], &policy),
                Err(Error::SsrfBlocked { .. })
            ));
        }
        assert_eq!(
            checked_addresses(vec![allowed], &policy).ok(),
            Some(vec![allowed])
        );
        Ok(())
    }

    #[test]
    fn redirects_validate_relative_targets_and_apply_policy_again() -> Result<(), Box<dyn std::error::Error>>
    {
        let policy = RemoteFetchPolicy::default()
            .enabled(true)
            .allowed_hosts(vec!["files.example.com".into()]);
        let url = validate_remote_url("https://files.example.com/one/two", &policy)?;
        let response = |location: &str| {
            http::Response::builder()
                .status(302)
                .header("Location", location)
                .body(reqwest::Body::from(""))
                .map(Response::from)
        };
        assert_eq!(
            redirect_target(&url, &response("../three")?, &policy)?.as_str(),
            "https://files.example.com/three"
        );
        for location in [
            "https://127.0.0.1/",
            "http://files.example.com/file",
            "//mirror.example.com/file",
        ] {
            assert!(matches!(
                redirect_target(&url, &response(location)?, &policy),
                Err(Error::SsrfBlocked { .. })
            ));
        }
        Ok(())
    }

    #[tokio::test]
    async fn fetch_follows_valid_redirects_and_enforces_status_and_hop_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = "https://files.example.com/start";
        let policy = RemoteFetchPolicy::default().enabled(true).max_redirects(1);
        let mut visited = Vec::new();
        let response = fetch(raw, Method::HEAD, &policy, async |url, method, _| {
            assert_eq!(method, Method::HEAD);
            visited.push(url.path().to_owned());
            let response = if url.path() == "/start" {
                http::Response::builder().status(302).header("Location", "/next")
            } else {
                http::Response::builder()
                    .status(200)
                    .header("Content-Length", "42")
            };
            response
                .body(reqwest::Body::from(""))
                .map(Response::from)
                .map_err(|_| failed("test response"))
        })
        .await?;
        assert_eq!(visited, ["/start", "/next"]);
        assert_eq!(content_length(&response), Some(42));
        let result = fetch(raw, Method::GET, &policy, async |_, method, _| {
            assert_eq!(method, Method::GET);
            http::Response::builder()
                .status(307)
                .header("Location", "/next")
                .body(reqwest::Body::from(""))
                .map(Response::from)
                .map_err(|_| failed("test response"))
        })
        .await;
        assert!(matches!(result, Err(Error::TooManyRedirects { max: 1 })));
        let result = fetch(raw, Method::GET, &policy, async |_, _, _| {
            http::Response::builder()
                .status(404)
                .body(reqwest::Body::from(""))
                .map(Response::from)
                .map_err(|_| failed("test response"))
        })
        .await;
        assert!(matches!(result, Err(Error::RemoteHttpStatus { status: 404 })));
        Ok(())
    }

    #[tokio::test]
    async fn rejects_announced_and_incremental_body_overages() -> Result<(), Box<dyn std::error::Error>> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let announced = http::Response::builder()
            .header("Content-Length", "6")
            .body(reqwest::Body::from("abcdef"))?;
        assert!(matches!(
            response_stream(announced.into(), deadline, Some(5)),
            Err(Error::Core(ZipStreamError::LimitExceeded { .. }))
        ));
        let chunks = stream::iter([
            Ok::<_, std::io::Error>(Bytes::from_static(b"abc")),
            Ok(Bytes::from_static(b"def")),
        ]);
        let response = http::Response::new(reqwest::Body::wrap_stream(chunks));
        let mut body = response_stream(response.into(), deadline, Some(5))?;
        assert_eq!(body.next().await.transpose()?, Some(Bytes::from_static(b"abc")));
        assert!(matches!(
            body.next().await,
            Some(Err(Error::Core(ZipStreamError::LimitExceeded { .. })))
        ));
        assert!(body.next().await.is_none());
        Ok(())
    }
}
