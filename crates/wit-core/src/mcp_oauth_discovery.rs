//! Restricted OAuth metadata HTTP client. No tokens or automatic redirects.
use crate::{Result, WitError};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use url::{Origin, Url};

fn rejected() -> WitError {
    WitError::Provider("OAuth discovery destination rejected".into())
}

// Conservative public IPv4-only policy for the first network increment.
// Reject entire special-purpose blocks rather than permit exceptions.
fn public_address(ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip else { return false };
    let [a, b, c, _] = ip.octets();
    !(matches!(a, 0 | 10 | 127 | 224..=255)
        || a == 100 && (64..=127).contains(&b)
        || a == 169 && b == 254
        || a == 172 && (16..=31).contains(&b)
        || a == 192 && (b == 168 || b == 0 || b == 88 && c == 99)
        || a == 198 && (b == 18 || b == 19 || b == 51 && c == 100)
        || a == 203 && b == 0 && c == 113)
}

pub(crate) fn approved_destination(url: &Url, origins: &[Origin]) -> Result<()> {
    if url.scheme() != "https"
        || !matches!(url.host(), Some(url::Host::Domain(d)) if d.contains('.') && !d.ends_with('.') && !d.ends_with(".local") && !d.ends_with(".localhost"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str().len() > 2048
        || url.port_or_known_default() != Some(443)
        || !origins.contains(&url.origin())
    {
        return Err(rejected());
    }
    Ok(())
}

fn checked_addresses(addresses: Vec<SocketAddr>) -> Result<Vec<SocketAddr>> {
    if addresses.is_empty()
        || addresses.len() > 64
        || addresses.iter().any(|a| match a.ip() {
            IpAddr::V4(_) => !public_address(a.ip()),
            IpAddr::V6(ip) => ip
                .to_ipv4_mapped()
                .is_some_and(|v| !public_address(IpAddr::V4(v))),
        })
    {
        return Err(rejected());
    }
    let addresses: Vec<_> = addresses
        .into_iter()
        .filter(|a| public_address(a.ip()))
        .collect();
    if addresses.is_empty() {
        return Err(rejected());
    }
    Ok(addresses)
}

/// Fetch an explicitly approved HTTPS metadata URL, pinning vetted IPv4
/// addresses. IPv6 is not used; no fallback to unvalidated DNS is permitted.
/// Caller must obtain origin approval from trusted local configuration or UI.
pub(crate) async fn pinned_client(
    url: &Url,
    approved_origins: &[Origin],
) -> Result<reqwest::Client> {
    approved_destination(url, approved_origins)?;
    let host = url.host_str().ok_or_else(rejected)?;
    let addresses =
        tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, 443)))
            .await
            .map_err(|_| rejected())?
            .map_err(|_| rejected())?
            .take(65)
            .collect();
    let addresses = checked_addresses(addresses)?;
    reqwest::Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| rejected())
}
pub async fn fetch_metadata(url: &Url, approved_origins: &[Origin]) -> Result<Vec<u8>> {
    fetch_optional_metadata(url, approved_origins)
        .await?
        .ok_or_else(rejected)
}
pub(crate) async fn fetch_optional_metadata(
    url: &Url,
    approved_origins: &[Origin],
) -> Result<Option<Vec<u8>>> {
    let client = pinned_client(url, approved_origins).await?;
    let response = client
        .get(url.clone())
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| rejected())?;
    if matches!(response.status().as_u16(), 404 | 410) {
        return Ok(None);
    }
    bounded_body(response, 64 * 1024).await.map(Some)
}
pub(crate) async fn bounded_body(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>> {
    if !response.status().is_success() {
        return Err(rejected());
    }

    if response.content_length().is_some_and(|n| n > cap as u64) {
        return Err(rejected());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| rejected())? {
        if chunk.len() > cap - body.len() {
            return Err(rejected());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// RFC 9728 resource metadata path; caller may separately approve a challenge URL.
pub fn resource_metadata_url(resource: &Url) -> Result<Url> {
    approved_destination(resource, &[resource.origin()])?;
    let mut url = resource.clone();
    let path = if resource.path() == "/" {
        ""
    } else {
        resource.path()
    };
    url.set_path(&format!("/.well-known/oauth-protected-resource{path}"));
    Ok(url)
}

/// OpenID Connect discovery path for an already approved issuer.
pub fn oidc_metadata_url(issuer: &Url) -> Result<Url> {
    approved_destination(issuer, &[issuer.origin()])?;
    let mut url = issuer.clone();
    url.set_path(&format!(
        "{}/.well-known/openid-configuration",
        issuer.path().trim_end_matches('/')
    ));
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blocks_private_and_special_addresses() {
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!public_address(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_address("8.8.8.8".parse().unwrap()));
    }
    #[test]
    fn mixed_dns_answers_fail_closed() {
        let good = "8.8.8.8:443".parse().unwrap();
        let bad = "127.0.0.1:443".parse().unwrap();
        assert!(checked_addresses(vec![good, bad]).is_err());
        assert!(checked_addresses(vec![]).is_err());
        assert_eq!(checked_addresses(vec![good]).unwrap(), vec![good]);
    }
    #[test]
    fn explicit_origin_required() {
        let u = Url::parse("https://auth.example/metadata").unwrap();
        assert!(approved_destination(&u, &[]).is_err());
        assert!(approved_destination(&u, &[u.origin()]).is_ok());
        for s in [
            "https://other.example/metadata",
            "https://auth.example:444/metadata",
            "https://user@auth.example/metadata",
            "https://auth.example/metadata?secret=x",
            "https://127.0.0.1/",
        ] {
            assert!(approved_destination(&Url::parse(s).unwrap(), &[u.origin()]).is_err());
        }
    }
    #[test]
    fn discovery_paths() {
        let u = Url::parse("https://auth.example/tenant").unwrap();
        assert_eq!(
            resource_metadata_url(&u).unwrap().as_str(),
            "https://auth.example/.well-known/oauth-protected-resource/tenant"
        );
        assert_eq!(
            oidc_metadata_url(&u).unwrap().as_str(),
            "https://auth.example/tenant/.well-known/openid-configuration"
        );
    }
}
