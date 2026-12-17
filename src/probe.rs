//! Server capability probing: size, range support, filename, validators.

use crate::util::{filename_from_content_disposition, filename_from_url};
use anyhow::{bail, Context, Result};
use reqwest::header::{
    HeaderMap, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, ETAG, RANGE,
};
use reqwest::{Client, StatusCode};

#[derive(Debug, Clone)]
pub struct ProbeInfo {
    pub final_url: url::Url,
    pub size: Option<u64>,
    pub accepts_ranges: bool,
    pub filename: String,
    pub etag: Option<String>,
}

/// Parse `bytes 0-0/12345` into the total length.
pub fn total_from_content_range(v: &str) -> Option<u64> {
    v.rsplit('/').next()?.trim().parse().ok()
}

pub async fn probe(client: &Client, url: &url::Url, headers: &HeaderMap) -> Result<ProbeInfo> {
    // A 1-byte ranged GET is more widely honoured than HEAD and tells us about range support.
    let resp = client
        .get(url.clone())
        .headers(headers.clone())
        .header(RANGE, "bytes=0-0")
        .send()
        .await
        .with_context(|| format!("connecting to {url}"))?;

    let status = resp.status();
    if !(status.is_success() || status == StatusCode::RANGE_NOT_SATISFIABLE) {
        bail!("server answered {status} for {url}");
    }
    let h = resp.headers();
    let (size, accepts_ranges) = if status == StatusCode::PARTIAL_CONTENT {
        let total = h
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(total_from_content_range);
        (total, total.is_some())
    } else if status == StatusCode::RANGE_NOT_SATISFIABLE {
        // Empty file.
        (Some(0), false)
    } else {
        let len = h
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let ranges = h
            .get(ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
        // A 200 to a ranged request means the range was ignored.
        let _ = ranges;
        (len, false)
    };

    let final_url = resp.url().clone();
    let filename = h
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(filename_from_content_disposition)
        .or_else(|| filename_from_url(&final_url))
        .or_else(|| filename_from_url(url))
        .unwrap_or_else(|| "download".to_string());
    let etag = h.get(ETAG).and_then(|v| v.to_str().ok()).map(str::to_owned);
    drop(resp);

    Ok(ProbeInfo {
        final_url,
        size,
        accepts_ranges,
        filename,
        etag,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        assert_eq!(total_from_content_range("bytes 0-0/12345"), Some(12345));
        assert_eq!(total_from_content_range("bytes 0-0/*"), None);
    }
}
