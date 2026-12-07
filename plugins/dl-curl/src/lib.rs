//! HTTP(S) transport based on `ureq` and rustls.
//!
//! Resume is implemented with a `Range` header. If a server ignores the range
//! and returns `200`, the destination is truncated and rewritten from scratch.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::time::Duration;

use urpm_api::{
    Downloader, FetchOutcome, FetchRequest, ProgressSink, Result, TransportCapabilities, UrpmError,
};

#[derive(Debug, Clone)]
pub struct HttpDownloader {
    proxy: Option<String>,
    timeout: Duration,
}

impl Default for HttpDownloader {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpDownloader {
    pub fn new() -> Self {
        Self {
            proxy: None,
            timeout: Duration::from_secs(60),
        }
    }

    pub fn with_proxy(mut self, proxy: impl Into<String>) -> Self {
        self.proxy = Some(proxy.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn agent(&self) -> Result<ureq::Agent> {
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(self.timeout)
            .timeout_read(self.timeout);
        if let Some(proxy) = &self.proxy {
            let proxy = ureq::Proxy::new(proxy).map_err(|err| UrpmError::Download {
                url: proxy.clone(),
                message: format!("invalid proxy: {err}"),
            })?;
            builder = builder.proxy(proxy);
        }
        Ok(builder.build())
    }
}

impl Downloader for HttpDownloader {
    fn fetch(&self, req: &FetchRequest, progress: &mut dyn ProgressSink) -> Result<FetchOutcome> {
        let agent = self.agent()?;
        let mut request = agent.get(&req.url);
        for (name, value) in &req.headers {
            request = request.set(name, value);
        }
        if req.resume_from > 0 {
            request = request.set("Range", &format!("bytes={}-", req.resume_from));
        }

        let response = request.call().map_err(|err| download_error(req, err))?;
        let status = response.status();
        if !(200..300).contains(&status) {
            return Err(download_error_message(
                req,
                &format!("HTTP status {status}"),
            ));
        }

        let resumed = status == 206 && req.resume_from > 0;
        let mut options = OpenOptions::new();
        options.write(true).create(true);
        if resumed {
            options.append(true);
        } else {
            options.truncate(true);
        }
        let mut output = options
            .open(&req.destination)
            .map_err(|err| io_error(req, err))?;

        let total = response
            .header("Content-Length")
            .and_then(|value| value.parse::<u64>().ok());
        progress.start(req.url.as_str(), total);

        let mut reader = response.into_reader();
        let mut buffer = [0u8; 64 * 1024];
        let mut bytes = 0u64;
        loop {
            let count = reader.read(&mut buffer).map_err(|err| io_error(req, err))?;
            if count == 0 {
                break;
            }
            output
                .write_all(&buffer[..count])
                .map_err(|err| io_error(req, err))?;
            bytes += count as u64;
            progress.advance(count as u64);
        }
        output.flush().map_err(|err| io_error(req, err))?;
        progress.finish();

        Ok(FetchOutcome {
            bytes,
            resumed,
            final_url: req.url.clone(),
        })
    }

    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities {
            resume: true,
            range: true,
            proxy: true,
            tls: true,
            ftp: false,
        }
    }
}

fn download_error(req: &FetchRequest, err: ureq::Error) -> UrpmError {
    download_error_message(req, &err.to_string())
}

fn io_error(req: &FetchRequest, err: std::io::Error) -> UrpmError {
    download_error_message(req, &err.to_string())
}

fn download_error_message(req: &FetchRequest, message: &str) -> UrpmError {
    UrpmError::Download {
        url: req.url.clone(),
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("urpm-dl-curl-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct NullProgress;
    impl ProgressSink for NullProgress {
        fn start(&mut self, _label: &str, _total: Option<u64>) {}
        fn advance(&mut self, _bytes: u64) {}
        fn finish(&mut self) {}
    }

    fn serve(
        status: &'static str,
        headers: Vec<(&'static str, String)>,
        body: &'static [u8],
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let mut response = format!("HTTP/1.1 {status}\r\n");
            for (name, value) in &headers {
                response.push_str(&format!("{name}: {value}\r\n"));
            }
            response.push_str(&format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            ));
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        });
        (format!("http://{address}/payload"), handle)
    }

    fn request(url: String, destination: PathBuf, resume_from: u64) -> FetchRequest {
        FetchRequest {
            url,
            destination,
            resume_from,
            expected_size: None,
            expected_digest: None,
            timeout: None,
            headers: Vec::new(),
        }
    }

    #[test]
    fn downloads_body() {
        let dir = TempDir::new();
        let (url, server) = serve("200 OK", Vec::new(), b"hello http");
        let destination = dir.path().join("payload");
        let outcome = HttpDownloader::new()
            .fetch(&request(url, destination.clone(), 0), &mut NullProgress)
            .unwrap();
        server.join().unwrap();

        assert_eq!(outcome.bytes, 10);
        assert!(!outcome.resumed);
        assert_eq!(fs::read(destination).unwrap(), b"hello http");
    }

    #[test]
    fn appends_partial_response() {
        let dir = TempDir::new();
        let destination = dir.path().join("payload");
        fs::write(&destination, b"hello ").unwrap();
        let (url, server) = serve(
            "206 Partial Content",
            vec![("Content-Range", "bytes 6-10/11".to_string())],
            b"world",
        );
        let outcome = HttpDownloader::new()
            .fetch(&request(url, destination.clone(), 6), &mut NullProgress)
            .unwrap();
        server.join().unwrap();

        assert!(outcome.resumed);
        assert_eq!(fs::read(destination).unwrap(), b"hello world");
    }

    #[test]
    fn truncates_when_server_ignores_range() {
        let dir = TempDir::new();
        let destination = dir.path().join("payload");
        fs::write(&destination, b"stale").unwrap();
        let (url, server) = serve("200 OK", Vec::new(), b"fresh");
        let outcome = HttpDownloader::new()
            .fetch(&request(url, destination.clone(), 3), &mut NullProgress)
            .unwrap();
        server.join().unwrap();

        assert!(!outcome.resumed);
        assert_eq!(fs::read(destination).unwrap(), b"fresh");
    }

    #[test]
    fn reports_http_error() {
        let dir = TempDir::new();
        let (url, server) = serve("404 Not Found", Vec::new(), b"");
        let err = HttpDownloader::new()
            .fetch(
                &request(url, dir.path().join("payload"), 0),
                &mut NullProgress,
            )
            .unwrap_err();
        server.join().unwrap();
        assert!(err.to_string().contains("404"));
    }
}
