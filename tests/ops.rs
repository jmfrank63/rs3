//! Operations tests against the real binary: structured request logs and env aliases.
#[cfg(test)]
mod common;

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use serde_json::Value;

    use crate::common::{Server, TempDir, free_port};

    fn poll<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(found) = f() {
                return found;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn log_lines(dir: &std::path::Path, port: u16) -> Vec<Value> {
        let path = dir.join(format!("rs3-{port}.log"));
        let text = std::fs::read_to_string(path).unwrap_or_default();
        text.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect()
    }

    #[test]
    fn a_request_writes_a_parseable_json_log_line_without_query() {
        let dir = TempDir::new("ops-log");
        let server = Server::start(&dir.0, None, &[]);
        let (status, body) = server.request_status("GET", "/v2/list?secret=1", "");
        assert_eq!((status, body.as_str()), (200, "[]"));
        let line = poll("the request log line", 10, || {
            log_lines(&dir.0, server.port)
                .into_iter()
                .find(|line| line["path"] == "/v2/list")
        });
        assert_eq!(line["level"], "info");
        assert_eq!(line["event"], "http_request");
        assert_eq!(line["method"], "GET");
        assert_eq!(line["status"], 200);
        assert!(
            line["ts_ms"]
                .as_u64()
                .is_some_and(|ts| ts > 1_700_000_000_000)
        );
        assert!(line["duration_ms"].as_u64().is_some());
        let text = std::fs::read_to_string(dir.0.join(format!("rs3-{}.log", server.port))).unwrap();
        assert!(
            !text.contains("secret"),
            "query leaked into the log: {text}"
        );
        let (status, body) = server.request_status("GET", "/nope", "");
        assert_eq!((status, body.as_str()), (404, ""));
        poll("the second request log line", 10, || {
            log_lines(&dir.0, server.port)
                .into_iter()
                .find(|line| line["path"] == "/nope" && line["status"] == 404)
                .map(|_| ())
        });
    }

    #[test]
    fn a_slow_request_logs_its_measured_duration() {
        let dir = TempDir::new("ops-slow-log");
        let server = Server::start(&dir.0, None, &[]);
        let body = serde_json::json!({
            "slow": "const t = Date.now() + 80; while (Date.now() < t) {} 'ok'"
        })
        .to_string();
        let (status, echoed) = server.request_status("POST", "/v2/insert", &body);
        assert_eq!(status, 200, "{echoed}");
        let (status, body) = server.request_status("PATCH", "/v2/key/slow", "");
        assert_eq!(
            (status, body.as_str()),
            (200, r#"{"key":"slow","result":"ok"}"#)
        );
        let line = poll("the slow request log line", 10, || {
            log_lines(&dir.0, server.port)
                .into_iter()
                .find(|line| line["path"] == "/v2/key/slow")
        });
        let duration = line["duration_ms"].as_u64().unwrap();
        assert!(duration >= 50, "duration_ms was {duration}");
    }

    #[test]
    fn an_unsettled_promise_answers_422_and_logs_the_error() {
        let dir = TempDir::new("ops-unsettled");
        let server = Server::start(&dir.0, None, &[]);
        let seed = serde_json::json!({"pending": "new Promise(() => {})"}).to_string();
        let (status, body) = server.request_status("POST", "/v2/insert", &seed);
        assert_eq!(status, 200, "{body}");
        let (status, body) = server.request_status("PATCH", "/key/pending", "");
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            body,
            r#"{"error":"js_error","message":"Uncaught Error: promise did not settle"}"#
        );
        poll("the unsettled promise error log", 5, || {
            let log = dir.0.join(format!("rs3-{}.log", server.port));
            let text = std::fs::read_to_string(log).unwrap_or_default();
            text.contains("promise did not settle").then_some(())
        });
    }

    #[test]
    fn server_env_aliases_configure_the_real_server() {
        let dir = TempDir::new("ops-alias");
        let port = free_port();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_rs3"));
        command
            .env_remove("SERVER.HOST")
            .env_remove("SERVER.PORT")
            .env_remove("STORAGE.PATH")
            .env("SERVER__HOST", "127.0.0.1")
            .env("SERVER__PORT", port.to_string())
            .current_dir(&dir.0)
            .stdout(Stdio::piped());
        let log = dir.0.join(format!("rs3-{port}.log"));
        let stderr = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .unwrap();
        command.stderr(stderr);
        let server = Server::spawn(command, port, Duration::from_secs(30), Some(&log));
        let got: Value = serde_json::from_str(&server.request("GET", "/v2/ip", "")).unwrap();
        assert_eq!(got["ip"], "127.0.0.1");
    }
}
