use async_trait::async_trait;
use reqwest::{redirect::Policy, Client, Response, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

const LIMIT: usize = 2 * 1024 * 1024;
pub const EXCERPT_LIMIT: usize = 12_000;
type Result<T> = std::result::Result<T, String>;

pub struct Page {
    pub url: String,
    pub text: String,
    pub truncated: bool,
}

#[async_trait]
pub trait Web: Send + Sync {
    async fn search(&self, query: &str) -> Result<Value>;
    async fn fetch(&self, url: Url) -> Result<Page>;
}

pub struct PublicWeb {
    client: Client,
    key: String,
}

fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(Policy::none())
        .no_proxy()
}

impl PublicWeb {
    pub fn new(key: String) -> Result<Self> {
        Ok(Self {
            client: client().build().map_err(|_| "cannot start search client")?,
            key,
        })
    }
}

pub fn public_url(raw: &str) -> Result<Url> {
    if raw.len() > 2048 {
        return Err("URL exceeds 2,048 bytes".into());
    }
    let mut url = Url::parse(raw).map_err(|_| "invalid URL")?;
    let scheme = url.scheme();
    if !matches!(
        (scheme, url.port_or_known_default()),
        ("http", Some(80)) | ("https", Some(443))
    ) || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("fetch requires an HTTP(S) URL on its default port without credentials".into());
    }
    let host = url.domain().ok_or("fetch requires a public DNS hostname")?;
    if host.len() > 253
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        || !host.contains('.')
        || [
            "localhost",
            "local",
            "internal",
            "home",
            "lan",
            "test",
            "invalid",
            "example",
            "onion",
            "arpa",
        ]
        .contains(&host.rsplit('.').next().unwrap_or_default())
    {
        return Err("fetch requires a public DNS hostname".into());
    }
    url.set_fragment(None);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_public_targets() {
        for url in [
            "file:///tmp/key",
            "https://user:pass@vendor.com/",
            "https://vendor.com:8080/",
            "http://127.0.0.1/",
            "http://0x7f000001/",
            "http://[::ffff:127.0.0.1]/",
            "https://printer.local/",
            "https://api.internal/",
            "https://intranet/",
            "https://foo..com/",
        ] {
            assert!(public_url(url).is_err(), "{url}");
        }
        assert_eq!(
            public_url("https://VENDOR.com/price#annual")
                .unwrap()
                .as_str(),
            "https://vendor.com/price"
        );
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "100.100.100.200",
            "192.168.10.2",
            "198.18.0.8",
            "203.0.113.1",
            "::ffff:127.0.0.1",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2002::1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "2606:4700::1111"] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn extracts_ordered_visible_text_with_a_byte_cap() {
        assert_eq!(
            extract(true, "<title>Skip</title><main>Basic <script>Skip</script><b>USD 20</b><p>per month</p></main>"),
            ("Basic USD 20 per month".into(), false)
        );
        let (text, cut) = extract(false, &"éclair ".repeat(EXCERPT_LIMIT));
        assert!(cut && text.len() <= EXCERPT_LIMIT);
        assert!(text.ends_with("éclair"));
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127 | 224..=255, _, _)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
    )
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!((a, b), (0x2001, 0..=0x1ff | 0xdb8) | (0x2002 | 0x3fff, _))
        }
    }
}

async fn addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    // Resolve once, reject mixed public/private answers, and pin the accepted
    // addresses in the HTTP client so it cannot resolve again at connect time.
    let addrs: Vec<_> = tokio::net::lookup_host((format!("{host}."), port))
        .await
        .map_err(|_| "hostname resolution failed")?
        .collect();
    if addrs.is_empty() || addrs.iter().any(|addr| !public_ip(addr.ip())) {
        return Err("hostname did not resolve exclusively to public addresses".into());
    }
    Ok(addrs)
}

async fn body(mut response: Response) -> Result<Vec<u8>> {
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Err("web response exceeds 2 MiB".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "web response read failed")?
    {
        if chunk.len() > LIMIT - bytes.len() {
            return Err("web response exceeds 2 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn extract(html: bool, raw: &str) -> (String, bool) {
    let doc;
    let pieces: Box<dyn Iterator<Item = &str>> = if html {
        doc = scraper::Html::parse_document(raw);
        Box::new(doc.tree.root().descendants().filter_map(|node| {
            let text = node.value().as_text()?;
            (!node.ancestors().any(|parent| {
                parent.value().as_element().is_some_and(|el| {
                    matches!(
                        el.name(),
                        "head" | "script" | "style" | "template" | "noscript" | "iframe" | "svg"
                    )
                })
            }))
            .then_some(text.as_ref())
        }))
    } else {
        Box::new(std::iter::once(raw))
    };
    let mut text = String::new();
    for word in pieces.flat_map(str::split_whitespace) {
        if text.len() + word.len() + 1 > EXCERPT_LIMIT {
            return (text, true);
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(word);
    }
    (text, false)
}

#[derive(Deserialize)]
struct SearchResponse {
    results: Vec<SearchHit>,
}

#[derive(Deserialize)]
struct SearchHit {
    title: Option<String>,
    url: String,
}

#[async_trait]
impl Web for PublicWeb {
    async fn search(&self, query: &str) -> Result<Value> {
        let response = self
            .client
            .post("https://api.exa.ai/search")
            .header("x-api-key", &self.key)
            .json(&json!({"query":query, "numResults":6, "type":"auto"}))
            .send()
            .await
            .map_err(|_| "Exa search request failed")?;
        if !response.status().is_success() {
            return Err(format!(
                "Exa search returned HTTP {}",
                response.status().as_u16()
            ));
        }
        let hits: SearchResponse = serde_json::from_slice(&body(response).await?)
            .map_err(|_| "Exa search returned invalid results")?;
        Ok(json!(hits
            .results
            .into_iter()
            .take(6)
            .filter_map(|hit| {
                Some(json!({
                    "title": hit.title.unwrap_or_default().chars().take(200).collect::<String>(),
                    "url": public_url(&hit.url).ok()?.as_str()
                }))
            })
            .collect::<Vec<_>>()))
    }

    async fn fetch(&self, mut url: Url) -> Result<Page> {
        for _ in 0..=4 {
            let host = url.domain().ok_or("invalid fetch hostname")?;
            let port = url.port_or_known_default().ok_or("invalid fetch port")?;
            let addrs = addresses(host, port).await?;
            let response = client()
                .resolve_to_addrs(host, &addrs)
                .build()
                .map_err(|_| "cannot start page client")?
                .get(url.clone())
                .header("User-Agent", "rs-agent-research/0.1")
                .send()
                .await
                .map_err(|_| "page request failed")?;
            if response.status().is_redirection() {
                let target = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|location| location.to_str().ok())
                    .ok_or("page redirect lacked a location")?;
                url = public_url(
                    url.join(target)
                        .map_err(|_| "invalid page redirect")?
                        .as_str(),
                )?;
                continue;
            }
            if !response.status().is_success() {
                return Err(format!("page returned HTTP {}", response.status().as_u16()));
            }
            let mime = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|header| header.to_str().ok())
                .unwrap_or_default()
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if !matches!(
                mime.as_str(),
                "text/html" | "application/xhtml+xml" | "text/plain" | "text/markdown"
            ) {
                return Err("page is not supported HTML or plain text".into());
            }
            let raw = body(response).await?;
            let (text, truncated) = extract(
                matches!(mime.as_str(), "text/html" | "application/xhtml+xml"),
                &String::from_utf8_lossy(&raw),
            );
            if text.is_empty() {
                return Err("page did not contain extractable text".into());
            }
            return Ok(Page {
                url: url.to_string(),
                text,
                truncated,
            });
        }
        Err("page exceeded the redirect limit".into())
    }
}
