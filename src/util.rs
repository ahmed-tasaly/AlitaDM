//! Small helpers: size parsing/formatting, filename handling, file IO.

use anyhow::{anyhow, Result};
use percent_encoding::percent_decode_str;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// Parse sizes such as `500k`, `2M`, `1.5GiB`, `1024` into bytes.
pub fn parse_size(s: &str) -> Result<u64> {
    let t = s.trim().to_ascii_lowercase();
    if t.is_empty() {
        return Err(anyhow!("empty size"));
    }
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.parse().map_err(|_| anyhow!("invalid size: {s}"))?;
    let mult: f64 = match unit.trim().trim_end_matches("/s") {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0_f64.powi(4),
        _ => return Err(anyhow!("unknown size unit in: {s}")),
    };
    Ok((n * mult) as u64)
}

/// Human readable byte count.
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.2} {}", UNITS[i])
    }
}

/// Strip characters that are illegal on common filesystems.
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned
    }
}

/// Extract a filename from a `Content-Disposition` header value.
pub fn filename_from_content_disposition(value: &str) -> Option<String> {
    // RFC 5987: filename*=UTF-8''percent%20encoded
    let lower = value.to_ascii_lowercase();
    if let Some(idx) = lower.find("filename*=") {
        let rest = &value[idx + "filename*=".len()..];
        let rest = rest.split(';').next().unwrap_or("").trim();
        let encoded = rest.splitn(3, '\'').nth(2).unwrap_or(rest);
        let decoded = percent_decode_str(encoded).decode_utf8_lossy().to_string();
        if !decoded.is_empty() {
            return Some(sanitize_filename(&decoded));
        }
    }
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find("filename=") {
        let idx = search_from + rel;
        search_from = idx + 1;
        // skip "filename*=" (handled above); this matches only plain "filename="
        if idx > 0 && lower.as_bytes()[idx - 1] == b'*' {
            continue;
        }
        let rest = value[idx + "filename=".len()..].trim_start();
        let name = if let Some(stripped) = rest.strip_prefix('"') {
            stripped.split('"').next().unwrap_or("")
        } else {
            rest.split(';').next().unwrap_or("").trim()
        };
        if !name.is_empty() {
            return Some(sanitize_filename(name));
        }
    }
    None
}

/// Derive a filename from the last path segment of a URL.
pub fn filename_from_url(url: &url::Url) -> Option<String> {
    let seg = url.path_segments()?.rfind(|s| !s.is_empty())?;
    let decoded = percent_decode_str(seg).decode_utf8_lossy().to_string();
    if decoded.is_empty() {
        None
    } else {
        Some(sanitize_filename(&decoded))
    }
}

/// Find a non-existing path by appending ` (n)` before the extension.
pub fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().to_string());
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for n in 1.. {
        let name = match &ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

/// Positional write that never touches a shared cursor (safe across threads).
pub fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = file.seek_write(buf, offset)?;
            if n == 0 {
                return Err(io::Error::from(io::ErrorKind::WriteZero));
            }
            buf = &buf[n..];
            offset += n as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1024").unwrap(), 1024);
        assert_eq!(parse_size("2k").unwrap(), 2048);
        assert_eq!(parse_size("1.5M").unwrap(), 1_572_864);
        assert_eq!(parse_size("1GiB").unwrap(), 1 << 30);
        assert!(parse_size("abc").is_err());
        assert_eq!(format_bytes(1536), "1.50 KiB");
    }

    #[test]
    fn content_disposition() {
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"a b.zip\"").unwrap(),
            "a b.zip"
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename*=UTF-8''na%C3%AFve.txt")
                .unwrap(),
            "naïve.txt"
        );
        assert_eq!(
            filename_from_content_disposition("attachment; filename=plain.bin; size=3").unwrap(),
            "plain.bin"
        );
        assert!(filename_from_content_disposition("inline").is_none());
    }

    #[test]
    fn url_names() {
        let u = url::Url::parse("https://x.org/a/b/my%20file.iso?x=1").unwrap();
        assert_eq!(filename_from_url(&u).unwrap(), "my file.iso");
        assert_eq!(sanitize_filename("a/b:c"), "a_b_c");
    }
}
