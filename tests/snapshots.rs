//! Workspace snapshots through the real binary, the real git CLI and a real cluster.
#[cfg(test)]
#[path = "common/bytes.rs"]
mod bytes;
#[cfg(test)]
mod common;

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use serde_json::{Value, json};

    use crate::bytes;
    use crate::common::{Server, TempDir};
    use rs3::snapshots::{MAX_BUNDLE_BYTES, checksum};

    fn git(cwd: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", cwd)
            .output()
            .expect("run git")
    }

    fn ok(cwd: &Path, args: &[&str]) -> String {
        let out = git(cwd, args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// Create a small repository in `dir/repo` and return `(bundle bytes, HEAD)`.
    fn make_bundle(dir: &Path) -> (Vec<u8>, String) {
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        ok(&repo, &["init", "-q", "-b", "main", "."]);
        ok(&repo, &["config", "user.email", "test@example.com"]);
        ok(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("notes.txt"), "hello snapshot\n").unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/lib.txt"), "nested file\n").unwrap();
        ok(&repo, &["add", "."]);
        ok(&repo, &["commit", "-q", "-m", "first"]);
        let head = ok(&repo, &["rev-parse", "HEAD"]);
        let bundle_path = dir.join("work.bundle");
        ok(
            &repo,
            &["bundle", "create", bundle_path.to_str().unwrap(), "--all"],
        );
        (std::fs::read(&bundle_path).unwrap(), head)
    }

    fn value(status: u16, body: &[u8], expected: u16) -> Value {
        assert_eq!(status, expected, "body: {}", String::from_utf8_lossy(body));
        serde_json::from_slice(body).unwrap_or_else(|e| {
            panic!("bad JSON {e}: {}", String::from_utf8_lossy(body));
        })
    }

    #[test]
    fn snapshot_backup_restores_with_git_validates_and_survives_restart() {
        let dir = TempDir::new("snapshots-backup");
        let (bundle, head) = make_bundle(&dir.0);
        let meta_shape = json!({
            "name": "work",
            "size": bundle.len(),
            "checksum": checksum(&bundle),
        });
        let db = dir.0.join("rs3.redb");
        let server = Server::start(&dir.0, Some(&db), &[]);

        let (status, body) =
            bytes::request_bytes(server.port, "PUT", "/v2/snapshots/work", &bundle);
        assert_eq!(value(status, &body, 200), meta_shape);
        let (status, body) =
            bytes::request_bytes(server.port, "PUT", "/v2/snapshots/work", &bundle);
        assert_eq!(value(status, &body, 200), meta_shape);
        let other = b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 HEAD\n\nOTHER";
        let (status, body) = bytes::request_bytes(server.port, "PUT", "/v2/snapshots/work", other);
        let conflict = value(status, &body, 409);
        assert_eq!(conflict["error"], "snapshot_exists", "{conflict}");

        for name in [".bad".to_owned(), "x".repeat(65)] {
            let path = format!("/v2/snapshots/{name}");
            for (method, payload) in [
                ("PUT", bundle.as_slice()),
                ("GET", b"".as_slice()),
                ("DELETE", b"".as_slice()),
            ] {
                let (status, body) = bytes::request_bytes(server.port, method, &path, payload);
                let err = value(status, &body, 422);
                assert_eq!(err["error"], "invalid_input", "{name} {method}: {err}");
            }
        }
        let mut big = bundle.clone();
        big.resize(MAX_BUNDLE_BYTES + 1, 0);
        for (path, payload) in [
            ("/v2/snapshots/bad", b"".as_slice()),
            ("/v2/snapshots/bad", b"not a bundle".as_slice()),
            (
                "/v2/snapshots/bad",
                b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 HEAD\n\n".as_slice(),
            ),
            ("/v2/snapshots/big", big.as_slice()),
        ] {
            let (status, body) = bytes::request_bytes(server.port, "PUT", path, payload);
            let err = value(status, &body, 422);
            assert_eq!(err["error"], "invalid_input", "{path}: {err}");
        }
        let mut at_limit = bundle.clone();
        at_limit.resize(MAX_BUNDLE_BYTES, 0);
        let (status, body) =
            bytes::request_bytes(server.port, "PUT", "/v2/snapshots/limit", &at_limit);
        assert_eq!(value(status, &body, 200)["size"], MAX_BUNDLE_BYTES);

        let (status, body) = bytes::request_bytes(server.port, "GET", "/v2/snapshots", b"");
        let listed = value(status, &body, 200);
        assert_eq!(listed.as_array().unwrap().len(), 2);
        assert_eq!(listed[0]["name"], "limit");
        assert_eq!(listed[1], meta_shape);
        let (status, body) = bytes::request_bytes(server.port, "GET", "/v2/snapshots/work", b"");
        assert_eq!(value(status, &body, 200), meta_shape);
        let (status, body) =
            bytes::request_bytes(server.port, "GET", "/v2/snapshots/work/bundle", b"");
        assert_eq!(status, 200);
        assert_eq!(body, bundle);
        for path in ["/v2/snapshots/missing", "/v2/snapshots/missing/bundle"] {
            let (status, body) = bytes::request_bytes(server.port, "GET", path, b"");
            assert_eq!(value(status, &body, 404)["error"], "not_found");
        }
        let (status, body) =
            bytes::request_bytes(server.port, "DELETE", "/v2/snapshots/missing", b"");
        assert_eq!(value(status, &body, 404)["error"], "not_found");

        let no_db = Server::start(&dir.0, None, &[]);
        for (method, path, payload) in [
            ("GET", "/v2/snapshots", b"".as_slice()),
            ("PUT", "/v2/snapshots/work", bundle.as_slice()),
            ("DELETE", "/v2/snapshots/work", b"".as_slice()),
        ] {
            let (status, body) = bytes::request_bytes(no_db.port, method, path, payload);
            assert_eq!(value(status, &body, 503)["error"], "unavailable");
        }
        drop(no_db);

        drop(server);
        let server = Server::start(&dir.0, Some(&db), &[]);
        let (status, body) = bytes::request_bytes(server.port, "GET", "/v2/snapshots/work", b"");
        assert_eq!(value(status, &body, 200), meta_shape);
        let got: Value =
            serde_json::from_str(&server.request("GET", "/v2/snapshots/work", "")).unwrap();
        assert_eq!(got, meta_shape);
        let (status, text) = server.request_status("GET", "/v2/snapshots", "");
        assert_eq!(status, 200);
        assert!(text.contains("work"), "{text}");
        let (status, body) =
            bytes::request_bytes(server.port, "GET", "/v2/snapshots/work/bundle", b"");
        assert_eq!(status, 200);
        assert_eq!(body, bundle);

        let downloaded = dir.0.join("downloaded.bundle");
        std::fs::write(&downloaded, &body).unwrap();
        let restored = dir.0.join("restored");
        ok(
            &dir.0,
            &[
                "clone",
                "-q",
                downloaded.to_str().unwrap(),
                restored.to_str().unwrap(),
            ],
        );
        assert_eq!(ok(&restored, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            std::fs::read_to_string(restored.join("notes.txt")).unwrap(),
            "hello snapshot\n"
        );
        assert_eq!(
            std::fs::read_to_string(restored.join("src/lib.txt")).unwrap(),
            "nested file\n"
        );
        assert_eq!(ok(&restored, &["status", "--porcelain"]), "");

        let (status, body) = bytes::request_bytes(server.port, "DELETE", "/v2/snapshots/work", b"");
        assert_eq!(value(status, &body, 200), meta_shape);
        for path in ["/v2/snapshots/work", "/v2/snapshots/work/bundle"] {
            let (status, body) = bytes::request_bytes(server.port, "GET", path, b"");
            assert_eq!(value(status, &body, 404)["error"], "not_found");
        }
        let (status, body) = bytes::request_bytes(server.port, "DELETE", "/v2/snapshots/work", b"");
        assert_eq!(value(status, &body, 404)["error"], "not_found");
    }
}
