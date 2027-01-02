//! The optional bearer-token boundary across HTTP, Raft peers and the ACP client.
#[cfg(test)]
mod common;

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::process::{Child, ChildStdin, Command as Process, Stdio};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use crate::common::{Server, TempDir, free_port, rs3};

    const TOKEN: &str = "s3cr3t-test-token";
    const TOKEN_ENV: &str = "AUTH.TOKEN";

    fn protected_server(dir: &TempDir) -> Server {
        Server::start(&dir.0, Some(&dir.0.join("rs3.db")), &[(TOKEN_ENV, TOKEN)])
    }

    fn bearer(token: &str) -> String {
        format!("Bearer {token}")
    }

    fn assert_unauthorized(response: &(u16, String, String), path: &str) {
        let (status, head, body) = response;
        assert_eq!(*status, 401, "{path}: {body}");
        assert!(
            head.to_ascii_lowercase()
                .contains("content-type: application/json"),
            "{path}: {}",
            head
        );
        assert!(
            head.to_ascii_lowercase()
                .contains("www-authenticate: bearer"),
            "{path}: {}",
            head
        );
        assert!(
            !body.contains(TOKEN),
            "the token leaked into {path}: {body}"
        );
        let parsed: Value = serde_json::from_str(body).expect("JSON error body");
        assert_eq!(parsed["error"], "unauthorized", "{path}: {parsed}");
        assert!(parsed["message"].is_string(), "{path}: {parsed}");
    }

    fn poll<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(found) = f() {
                return found;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn every_route_requires_the_bearer_token_and_refused_writes_do_nothing() {
        let dir = TempDir::new("auth-routes");
        let server = protected_server(&dir);
        let script = serde_json::json!({"probe": "rs3.insert({ran: '1'}); 'ok'"}).to_string();
        let insert = serde_json::json!({"k": "v"}).to_string();
        let bundle = String::from(
            "# v2 git bundle\n0000000000000000000000000000000000000000 refs/heads/main\n\nPACK",
        );
        let routes: Vec<(&str, &str, String)> = vec![
            ("GET", "/", String::new()),
            ("GET", "/ip", String::new()),
            ("GET", "/list", String::new()),
            ("GET", "/key/nope", String::new()),
            ("POST", "/insert", insert.clone()),
            ("DELETE", "/key/probe", String::new()),
            ("PATCH", "/key/probe", String::new()),
            ("GET", "/v2/list", String::new()),
            ("POST", "/v2/insert", insert.clone()),
            ("GET", "/v2/key/nope", String::new()),
            ("PATCH", "/v2/typescript/probe", String::new()),
            ("GET", "/v2/snapshots", String::new()),
            ("PUT", "/v2/snapshots/probe", bundle.clone()),
            ("GET", "/v2/snapshots/probe", String::new()),
            ("GET", "/v2/snapshots/probe/bundle", String::new()),
            ("DELETE", "/v2/snapshots/probe", String::new()),
            ("GET", "/goals/1", String::new()),
            (
                "POST",
                "/goals",
                serde_json::json!({"priority": 0, "budget": 1, "seed": 1, "prompt": "hi"})
                    .to_string(),
            ),
            ("GET", "/goals/checker", String::new()),
            ("POST", "/sessions", String::new()),
            ("GET", "/sessions/1", String::new()),
            ("GET", "/git/goal-1/HEAD", String::new()),
            ("GET", "/nope", String::new()),
        ];
        for (method, path, body) in &routes {
            for authorization in [None, Some("Basic abc".to_owned()), Some(bearer("wrong"))] {
                let response = server.request_raw(method, path, body, authorization.as_deref());
                assert_unauthorized(&response, path);
            }
        }
        // A token that differs only in its last character is refused too.
        let near = "s3cr3t-test-tokeX";
        let response = server.request_raw("GET", "/", "", Some(&bearer(near)));
        assert_unauthorized(&response, "/");
        // The refused writes left nothing behind.
        let (status, body) =
            server.request_status_with_authorization("GET", "/key/k", "", Some(&bearer(TOKEN)));
        assert_eq!(status, 404, "{body}");
        let (status, body) = server.request_status_with_authorization(
            "GET",
            "/v2/snapshots",
            "",
            Some(&bearer(TOKEN)),
        );
        assert_eq!((status, body.as_str()), (200, "[]"));
        let (status, body) =
            server.request_status_with_authorization("GET", "/goals/1", "", Some(&bearer(TOKEN)));
        assert_eq!(status, 404, "{body}");

        // With the right token every route family works; the scheme is case-insensitive.
        let (status, body) =
            server.request_status_with_authorization("GET", "/", "", Some(&bearer(TOKEN)));
        assert_eq!((status, body.as_str()), (200, r#""Welcome to rs3""#));
        let (status, body) = server.request_status_with_authorization(
            "POST",
            "/insert",
            &insert,
            Some(&bearer(TOKEN)),
        );
        assert_eq!(status, 200, "{body}");
        let (status, body) = server.request_status_with_authorization(
            "GET",
            "/key/k",
            "",
            Some(&format!("bearer {TOKEN}")),
        );
        assert_eq!((status, body.as_str()), (200, r#""v""#));
        let (status, body) = server.request_status_with_authorization(
            "POST",
            "/insert",
            &script,
            Some(&bearer(TOKEN)),
        );
        assert_eq!(status, 200, "{body}");
        let (status, body) = server.request_status_with_authorization(
            "PATCH",
            "/key/probe",
            "",
            Some(&bearer(TOKEN)),
        );
        assert_eq!((status, body.as_str()), (200, r#""ok""#), "{body}");
        let (status, body) =
            server.request_status_with_authorization("GET", "/key/ran", "", Some(&bearer(TOKEN)));
        assert_eq!((status, body.as_str()), (200, r#""1""#));
        let (status, body) = server.request_status_with_authorization(
            "PATCH",
            "/v2/typescript/probe",
            "",
            Some(&bearer(TOKEN)),
        );
        assert_eq!(status, 200, "{body}");
        assert!(body.contains(r#""result":"ok""#), "{body}");
        let (status, body) = server.request_status_with_authorization(
            "PUT",
            "/v2/snapshots/probe",
            &bundle,
            Some(&bearer(TOKEN)),
        );
        assert_eq!(status, 200, "{body}");
        let (status, body) = server.request_status_with_authorization(
            "DELETE",
            "/v2/snapshots/probe",
            "",
            Some(&bearer(TOKEN)),
        );
        assert_eq!(status, 200, "{body}");

        // The 401 is logged as an ordinary request line and the token never reaches the log.
        let log = dir.0.join(format!("rs3-{}.log", server.port));
        let line = poll("the 401 request log line", 10, || {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            text.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find(|line| line["path"] == "/v2/list" && line["status"] == 401)
        });
        assert_eq!(line["event"], "http_request");
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            !text.contains(TOKEN),
            "the token leaked into the log: {text}"
        );
    }

    #[test]
    fn an_explicitly_invalid_token_stops_startup_naming_the_key_without_echoing_it() {
        let long = "x".repeat(257);
        let cases: [(&str, &str); 5] = [
            ("", ""),
            ("two words", "two words"),
            ("tab\there", "tab\there"),
            ("café", "café"),
            (long.as_str(), long.as_str()),
        ];
        for (token, echoed) in cases {
            let dir = TempDir::new("auth-bad-token");
            let port = free_port();
            let stderr_path = dir.0.join("bad-token.stderr");
            let stderr_file = std::fs::File::create(&stderr_path).unwrap();
            let mut child = rs3(port, &dir.0, None)
                .env(TOKEN_ENV, token)
                .stdout(Stdio::null())
                .stderr(Stdio::from(stderr_file))
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("token {token:?} started instead of failing at startup");
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            assert!(!status.success(), "token {token:?} started");
            let stderr = std::fs::read_to_string(&stderr_path).unwrap_or_default();
            assert!(stderr.contains("AUTH.TOKEN"), "{stderr}");
            assert!(stderr.contains("error:"), "{stderr}");
            if !echoed.is_empty() {
                assert!(!stderr.contains(echoed), "token echoed in {stderr}");
            }
        }
    }

    #[test]
    fn the_token_type_hides_its_value_and_compares_without_echoing() {
        let token = rs3::config::AuthToken::parse("abc").unwrap();
        assert!(token.matches("abc"));
        assert!(!token.matches("abd"));
        assert!(!token.matches("ab"));
        assert!(!token.matches("abcd"));
        let debug = format!("{token:?}");
        assert!(debug.contains("redacted"), "{debug}");
        assert!(!debug.contains("abc"), "{debug}");
        let longest = "a".repeat(256);
        let longest_token = rs3::config::AuthToken::parse(longest.as_str()).unwrap();
        assert!(longest_token.matches(longest.as_str()));
        assert!(rs3::config::AuthToken::parse("a".repeat(257)).is_err());
        for bad in ["", "a b", "café"] {
            let error = rs3::config::AuthToken::parse(bad).unwrap_err();
            assert!(error.contains("AUTH.TOKEN"), "{error}");
        }
    }

    #[test]
    fn a_valid_token_starts_from_the_dotenv_file_and_an_unset_token_changes_nothing() {
        let plain = TempDir::new("auth-unset");
        let plain_server = Server::start(&plain.0, None, &[]);
        let (status, body) = plain_server.request_status("GET", "/", "");
        assert_eq!((status, body.as_str()), (200, r#""Welcome to rs3""#));

        let from_file = TempDir::new("auth-dotenv");
        std::fs::write(from_file.0.join(".env"), "AUTH.TOKEN=dotenv-token\n").unwrap();
        let server = Server::start(&from_file.0, None, &[]);
        let (status, body) = server.request_status("GET", "/", "");
        assert_eq!(status, 401, "{body}");
        let (status, body) =
            server.request_status_with_authorization("GET", "/", "", Some("Bearer dotenv-token"));
        assert_eq!((status, body.as_str()), (200, r#""Welcome to rs3""#));
    }

    /// A minimal protected 3-node cluster for the auth test.
    struct AuthCluster {
        nodes: Vec<Option<Server>>,
        ports: Vec<u16>,
        peers: String,
        dir: TempDir,
    }

    impl AuthCluster {
        fn start() -> Self {
            Self::start_n("auth-cluster-three", 3)
        }

        fn start_n(name: &str, n: usize) -> Self {
            let dir = TempDir::new(name);
            let listeners: Vec<TcpListener> = (0..n)
                .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
                .collect();
            let ports: Vec<u16> = listeners
                .iter()
                .map(|l| l.local_addr().unwrap().port())
                .collect();
            drop(listeners);
            let peers = ports
                .iter()
                .zip(1..)
                .map(|(port, id)| format!("{id}=127.0.0.1:{port}"))
                .collect::<Vec<_>>()
                .join(",");
            let mut cluster = Self {
                nodes: Vec::new(),
                ports,
                peers,
                dir,
            };
            for i in 0..cluster.ports.len() {
                let node = cluster.spawn(i);
                cluster.nodes.push(Some(node));
            }
            cluster
        }

        fn spawn(&self, i: usize) -> Server {
            let db = self.dir.0.join(format!("node{}.db", i + 1));
            let id = (i + 1).to_string();
            let env = [
                ("CLUSTER.NODE_ID", id.as_str()),
                ("CLUSTER.PEERS", self.peers.as_str()),
                ("CLUSTER.SNAPSHOT_EVERY", "50"),
                (TOKEN_ENV, TOKEN),
            ];
            Server::start_on(self.ports[i], &self.dir.0, Some(&db), &env)
        }

        fn node(&self, i: usize) -> &Server {
            self.nodes[i].as_ref().expect("node is killed")
        }

        fn kill(&mut self, i: usize) {
            self.nodes[i] = None;
        }

        fn leader(&self) -> usize {
            poll("a leader", 10, || {
                (0..self.nodes.len()).find(|&i| {
                    self.nodes[i].as_ref().is_some_and(|node| {
                        node.request_status("POST", "/raft/read_index", "").0 == 200
                    })
                })
            })
        }
    }

    #[test]
    fn a_shared_token_protects_a_three_node_cluster_through_leader_failover() {
        let mut cluster = AuthCluster::start();
        let leader = cluster.leader();
        let follower = (0..3).find(|i| *i != leader).unwrap();
        let body = cluster
            .node(follower)
            .request("POST", "/insert", r#"{"k":"v"}"#);
        assert!(!body.contains("error"), "{body}");
        poll("the write on every node", 10, || {
            (0..3)
                .all(|i| cluster.node(i).request_status("GET", "/key/k", "").0 == 200)
                .then_some(())
        });
        let created = poll("the goal to be created", 10, || {
            let reply = cluster.node(follower).request(
                "POST",
                "/goals",
                r#"{"priority":0,"budget":3,"seed":1,"prompt":"hi"}"#,
            );
            let value: Value = serde_json::from_str(&reply).ok()?;
            value["id"].as_u64()
        });
        poll("the goal to finish", 10, || {
            let reply = cluster
                .node(follower)
                .request("GET", &format!("/goals/{created}"), "");
            let goal: Value = serde_json::from_str(&reply).ok()?;
            (goal["status"] == "done").then_some(())
        });

        let other = (0..3).find(|i| *i != leader).unwrap();
        let (status, body) = cluster.node(other).request_status_with_authorization(
            "GET",
            "/raft/fragment/0",
            "",
            None,
        );
        assert_eq!(status, 401, "{body}");
        let (status, body) = cluster.node(other).request_status_with_authorization(
            "POST",
            "/raft/read_index",
            "",
            Some(&bearer("wrong")),
        );
        assert_eq!(status, 401, "{body}");
        let (status, body) =
            cluster
                .node(other)
                .request_status_with_authorization("POST", "/raft/vote", "{}", None);
        assert_eq!(status, 401, "{body}");
        let (status, _) = cluster
            .node(leader)
            .request_status("POST", "/raft/read_index", "");
        assert_eq!(status, 200, "the shared token authenticates peer routes");

        cluster.kill(leader);
        let new_leader = cluster.leader();
        let body = poll("the post-failover write", 10, || {
            let reply = cluster
                .node(new_leader)
                .request("POST", "/insert", r#"{"after":"kill"}"#);
            (!reply.contains("error")).then_some(reply)
        });
        assert!(!body.contains("error"), "{body}");
        poll("the post-failover read", 10, || {
            cluster
                .node(new_leader)
                .request_status("GET", "/key/after", "")
                .0
                .eq(&200)
                .then_some(())
        });
    }

    #[test]
    fn a_shared_token_cluster_seals_and_fetches_fragments() {
        let mut cluster = AuthCluster::start_n("auth-cluster-five", 5);
        let leader = cluster.leader();
        let follower = (0..5).find(|i| *i != leader).unwrap();
        let created = poll("the goal to be created", 10, || {
            let reply = cluster.node(follower).request(
                "POST",
                "/goals",
                r#"{"priority":0,"budget":2,"seed":1,"prompt":"hi"}"#,
            );
            let value: Value = serde_json::from_str(&reply).ok()?;
            value["id"].as_u64()
        });
        poll("the goal to finish", 10, || {
            let reply = cluster
                .node(follower)
                .request("GET", &format!("/goals/{created}"), "");
            let goal: Value = serde_json::from_str(&reply).ok()?;
            (goal["status"] == "done").then_some(())
        });
        poll("all five nodes to hold a fragment", 10, || {
            (0..5)
                .all(|i| {
                    let path = format!("/goals/{created}/storage");
                    let reply = cluster.node(i).request("GET", &path, "");
                    serde_json::from_str::<Value>(&reply)
                        .is_ok_and(|value| value["holds"] == "fragment")
                })
                .then_some(())
        });
        let leader = cluster.leader();
        let victim = (0..5).find(|i| *i != leader).unwrap();
        let survivor = (0..5).find(|i| *i != leader && *i != victim).unwrap();
        cluster.kill(leader);
        cluster.kill(victim);
        let goal = poll("the sealed goal after two kills", 10, || {
            let reply = cluster
                .node(survivor)
                .request("GET", &format!("/goals/{created}"), "");
            let goal: Value = serde_json::from_str(&reply).ok()?;
            (goal["status"] == "done").then_some(goal)
        });
        assert!(
            goal["output"].as_str().is_some_and(|out| !out.is_empty()),
            "{goal}"
        );
    }

    /// A minimal ACP stdio client for the token test.
    struct Acp {
        child: Child,
        stdin: Option<ChildStdin>,
        lines: Receiver<String>,
        stderr: std::path::PathBuf,
    }

    impl Acp {
        fn start(dir: &std::path::Path, url: &str, token: &str) -> Self {
            let stderr = dir.join(format!("acp-auth-{}.log", std::process::id()));
            let log = std::fs::File::create(&stderr).unwrap();
            let mut child = Process::new(env!("CARGO_BIN_EXE_rs3"))
                .args(["acp", url])
                .env(TOKEN_ENV, token)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(log)
                .spawn()
                .unwrap();
            let stdin = child.stdin.take();
            let stdout = child.stdout.take().unwrap();
            let (sent, lines) = channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if sent.send(line).is_err() {
                        break;
                    }
                }
            });
            Self {
                child,
                stdin,
                lines,
                stderr,
            }
        }

        fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
            let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            let stdin = self.stdin.as_mut().unwrap();
            stdin.write_all(request.to_string().as_bytes()).unwrap();
            stdin.write_all(b"\n").unwrap();
            stdin.flush().unwrap();
            let end = Instant::now() + Duration::from_secs(15);
            loop {
                let left = end.saturating_duration_since(Instant::now());
                let line = match self.lines.recv_timeout(left) {
                    Ok(line) => line,
                    Err(RecvTimeoutError::Timeout) => panic!("no response to {method}"),
                    Err(RecvTimeoutError::Disconnected) => {
                        panic!("rs3 acp exited: {}", self.stderr_text())
                    }
                };
                let message: Value = serde_json::from_str(&line).unwrap();
                if message["id"] == id {
                    return message;
                }
            }
        }

        fn stderr_text(&self) -> String {
            std::fs::read_to_string(&self.stderr).unwrap_or_default()
        }

        fn finish(&mut self) {
            self.stdin = None;
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < deadline, "rs3 acp did not exit");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Drop for Acp {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[test]
    fn the_acp_client_sends_the_token_and_fails_on_an_invalid_one() {
        let dir = TempDir::new("auth-acp");
        let server = protected_server(&dir);
        let url = format!("http://127.0.0.1:{}", server.port);
        let mut acp = Acp::start(&dir.0, &url, TOKEN);
        let init = acp.call(1, "initialize", json!({"protocolVersion": 1}));
        assert_eq!(init["result"]["protocolVersion"], 1);
        let session = acp.call(2, "session/new", json!({"cwd": "/", "mcpServers": []}));
        let session = session["result"]["sessionId"].as_str().unwrap().to_owned();
        let response = acp.call(
            3,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "hi"}]}),
        );
        assert_eq!(response["result"]["stopReason"], "max_tokens", "{response}");
        acp.finish();

        let mut refused = Acp::start(&dir.0, &url, "wrong-token");
        let init = refused.call(1, "initialize", json!({"protocolVersion": 1}));
        assert_eq!(init["result"]["protocolVersion"], 1);
        let response = refused.call(2, "session/new", json!({"cwd": "/", "mcpServers": []}));
        assert_eq!(response["error"]["code"], -32603, "{response}");
        let message = response["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("401"), "{response}");
        refused.finish();

        let output = Process::new(env!("CARGO_BIN_EXE_rs3"))
            .args(["acp", &url])
            .env(TOKEN_ENV, "")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success(), "acp started with an empty token");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("AUTH.TOKEN"), "{stderr}");
    }
}
