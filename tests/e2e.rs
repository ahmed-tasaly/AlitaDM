//! End-to-end test against a tiny local HTTP server with Range support.

use alitadm::{Downloader, Job, Settings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn payload(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i.wrapping_mul(31) % 251) as u8).collect()
}

async fn serve(data: Vec<u8>, ranges: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let data = data.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let range = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    .and_then(|l| l.split("bytes=").nth(1))
                    .and_then(|r| {
                        let (a, b) = r.trim().split_once('-')?;
                        Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
                    });
                let total = data.len();
                let resp = match (range, ranges) {
                    (Some((a, b)), true) => {
                        let b = b.min(total - 1);
                        let body = &data[a..=b];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{total}\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"test.bin\"\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        [head.into_bytes(), body.to_vec()].concat()
                    }
                    _ => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        [head.into_bytes(), data.clone()].concat()
                    }
                };
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://{addr}/file")
}

fn settings(dir: &std::path::Path) -> Settings {
    Settings {
        download_dir: dir.to_path_buf(),
        connections: 4,
        min_segment_size: 1024,
        ..Settings::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn segmented_download_is_byte_exact() {
    let data = payload(300_000);
    let url = serve(data.clone(), true).await;
    let dir = tempfile::tempdir().unwrap();
    let dm = Downloader::new(settings(dir.path())).unwrap();
    let mut job = Job::new(url);
    job.sha256 = Some(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&data)));
    let path = dm.download(&job, None).await.unwrap();
    assert_eq!(path.file_name().unwrap(), "test.bin");
    assert_eq!(std::fs::read(&path).unwrap(), data);
    // Housekeeping files are gone.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn falls_back_without_range_support() {
    let data = payload(50_000);
    let url = serve(data.clone(), false).await;
    let dir = tempfile::tempdir().unwrap();
    let dm = Downloader::new(settings(dir.path())).unwrap();
    let mut job = Job::new(url);
    job.filename = Some("plain.bin".into());
    let path = dm.download(&job, None).await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), data);
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_file_is_not_clobbered() {
    let data = payload(10_000);
    let url = serve(data.clone(), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("test.bin"), b"old").unwrap();
    let dm = Downloader::new(settings(dir.path())).unwrap();
    let path = dm.download(&Job::new(url), None).await.unwrap();
    assert_eq!(path.file_name().unwrap(), "test (1).bin");
    assert_eq!(std::fs::read(dir.path().join("test.bin")).unwrap(), b"old");
}

#[tokio::test(flavor = "multi_thread")]
async fn sha_mismatch_is_reported() {
    let url = serve(payload(1000), true).await;
    let dir = tempfile::tempdir().unwrap();
    let dm = Downloader::new(settings(dir.path())).unwrap();
    let mut job = Job::new(url);
    job.sha256 = Some("00".repeat(32));
    assert!(dm.download(&job, None).await.is_err());
}
