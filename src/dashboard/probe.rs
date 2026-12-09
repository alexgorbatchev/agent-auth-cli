//! A minimal HTTP GET for container health checks, so images need no curl or wget.

use crate::error::{AuthError, Result};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use url::Url;

const MAX_STATUS_LINE: usize = 1024;

/// Request `url` and return its status code when it is 2xx.
pub async fn probe(url: &Url, limit: Duration) -> Result<u16> {
    if url.scheme() != "http" {
        return Err(AuthError::Usage(format!(
            "probe supports http:// addresses only, got {url}"
        )));
    }
    let host = url
        .host_str()
        .ok_or_else(|| AuthError::Usage(format!("{url} has no host")))?;
    let port = url.port_or_known_default().unwrap_or(80);
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let work = async {
        let mut stream = TcpStream::connect((host.trim_matches(['[', ']']), port)).await?;
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        let mut head = Vec::new();
        let mut buf = [0u8; 256];
        while !head.contains(&b'\n') && head.len() < MAX_STATUS_LINE {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        Ok::<_, std::io::Error>(head)
    };
    let head = timeout(limit, work)
        .await
        .map_err(|_| AuthError::Timeout(format!("{url} did not answer")))??;
    let line = String::from_utf8_lossy(&head);
    let status = line
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| AuthError::Protocol(format!("{url} did not answer with HTTP")))?;
    if (200..300).contains(&status) {
        Ok(status)
    } else {
        Err(AuthError::Protocol(format!("{url} answered HTTP {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn serve_once(reply: &'static [u8]) -> Url {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = socket.read(&mut buf).await;
            let _ = socket.write_all(reply).await;
        });
        Url::parse(&format!("http://{addr}/health?x=1")).unwrap()
    }

    #[tokio::test]
    async fn probe_accepts_2xx_only() {
        let limit = Duration::from_secs(5);
        let ok = serve_once(b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nok\n").await;
        assert_eq!(probe(&ok, limit).await.unwrap(), 200);
        let bad = serve_once(b"HTTP/1.1 503 Service Unavailable\r\n\r\n").await;
        assert!(
            probe(&bad, limit)
                .await
                .unwrap_err()
                .to_string()
                .contains("503")
        );
        let junk = serve_once(b"hello").await;
        assert_eq!(
            probe(&junk, limit).await.unwrap_err().code(),
            "protocol_error"
        );
        let tls = Url::parse("https://127.0.0.1:1/").unwrap();
        assert_eq!(
            probe(&tls, limit).await.unwrap_err().code(),
            "invalid_arguments"
        );
        let closed = Url::parse("http://127.0.0.1:1/").unwrap();
        assert_eq!(probe(&closed, limit).await.unwrap_err().code(), "io_error");
    }
}
