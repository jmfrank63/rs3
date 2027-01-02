//! Git-backed coding goals through the real binary and the real git CLI.
#[cfg(test)]
mod common;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use crate::common::{Server, TempDir};
    use rs3::journal::{Journal, Record};

    const PASSING: &str = "function add(a: number, b: number): number { return a + b; }\n\
        test(\"adds\", () => { expect(add(1, 2)).toEqual(3); });";
    const TYPE_ERROR: &str = "const n: number = \"s\";\n\
        test(\"t\", () => { expect(1).toEqual(1); });";
    const FAILING_TEST: &str = "function add(a: number, b: number): number { return a - b; }\n\
        test(\"adds\", () => { expect(add(1, 2)).toEqual(3); });";

    fn reply(source: &str) -> String {
        json!({"explanation": "x", "files": {"a.ts": source}}).to_string()
    }

    fn start(dir: &TempDir, replies: &[String]) -> Server {
        start_with_env(dir, replies, &[])
    }

    fn start_with_env(dir: &TempDir, replies: &[String], extra: &[(&str, &str)]) -> Server {
        let file = dir.0.join("r.json");
        std::fs::write(&file, serde_json::to_string(replies).unwrap()).unwrap();
        let db = dir.0.join("rs3.redb");
        let mut env = vec![("MODEL.REPLIES", file.to_str().unwrap())];
        env.extend_from_slice(extra);
        Server::start(&dir.0, Some(&db), &env)
    }

    fn create(server: &Server, body: &Value) -> u64 {
        let (status, text) = server.request_status("POST", "/goals", &body.to_string());
        assert_eq!(status, 201, "{text}");
        serde_json::from_str::<Value>(&text).unwrap()["id"]
            .as_u64()
            .unwrap()
    }

    fn code(task: &str, max_iterations: u32) -> Value {
        json!({"kind": "code", "task": task, "spec": "add two numbers", "max_iterations": max_iterations})
    }

    fn get(server: &Server, id: u64) -> Value {
        serde_json::from_str(&server.request("GET", &format!("/goals/{id}"), "")).unwrap()
    }

    fn finished(server: &Server, id: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let goal = get(server, id);
            if goal["status"] == "done" {
                return goal;
            }
            assert!(
                Instant::now() < deadline,
                "goal {id} never finished: {goal}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn text(value: &Value) -> String {
        value.as_str().unwrap().to_owned()
    }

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

    #[test]
    fn git_clone_checks_out_a_passing_goal_read_only() {
        let dir = TempDir::new("git-clone");
        let server = start(&dir, &[reply(TYPE_ERROR), reply(PASSING)]);
        let id = create(&server, &code("write add", 3));
        let goal = finished(&server, id);
        assert_eq!(goal["outcome"], "success", "{goal}");
        let commit = text(&goal["commit"]);
        let repository = text(&goal["repository"]);
        assert_eq!(repository, format!("/git/goal-{id}"));

        let info_refs = format!("/git/goal-{id}/info/refs?service=git-upload-pack");
        let (status, body) = server.request_status("GET", &info_refs, "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, format!("{commit}\trefs/heads/main\n"));
        let (status, body) = server.request_status("GET", &format!("/git/goal-{id}/HEAD"), "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, "ref: refs/heads/main\n");
        let (status, _) = server.request_status("HEAD", &info_refs, "");
        assert_eq!(status, 200);

        let out = dir.0.join("clone");
        let url = format!("http://127.0.0.1:{}/git/goal-{id}", server.port);
        let run = git(&dir.0, &["clone", &url, out.to_str().unwrap()]);
        assert!(
            run.status.success(),
            "clone failed: stdout={} stderr={}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(std::fs::read(out.join("a.ts")).unwrap(), PASSING.as_bytes());
        let head = git(&out, &["rev-parse", "HEAD"]);
        assert!(head.status.success());
        assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), commit);
        let count = git(&out, &["rev-list", "--count", "HEAD"]);
        assert!(count.status.success());
        assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "1");
        let status_out = git(&out, &["status", "--porcelain"]);
        assert!(status_out.status.success());
        assert!(status_out.stdout.is_empty(), "{status_out:?}");

        for method in ["POST", "PUT", "DELETE"] {
            let (status, _) = server.request_status(method, &format!("/git/goal-{id}/HEAD"), "x");
            assert_eq!(status, 405, "{method}");
        }
        let (status, body) = server.request_status("GET", &info_refs, "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, format!("{commit}\trefs/heads/main\n"));
    }

    #[test]
    fn failed_goals_unknown_repositories_and_unsafe_paths_answer_404() {
        let dir = TempDir::new("git-404");
        let server = start(&dir, &[reply(FAILING_TEST)]);
        let failed_id = create(&server, &code("add", 1));
        let failed = finished(&server, failed_id);
        assert_eq!(failed["outcome"], "max_iterations", "{failed}");
        assert_eq!(failed["commit"], Value::Null, "{failed}");
        assert_eq!(failed["repository"], Value::Null, "{failed}");

        for path in [
            format!("/git/goal-{failed_id}/info/refs"),
            format!("/git/goal-{failed_id}/HEAD"),
            "/git/goal-999/info/refs".to_owned(),
            "/git/goal-999/HEAD".to_owned(),
            "/git/goal-999/objects/00/00000000000000000000000000000000000000".to_owned(),
            format!("/git/goal-{failed_id}/objects/info/packs"),
            format!("/git/goal-{failed_id}/objects/zz/{}", "0".repeat(38)),
            format!("/git/goal-{failed_id}/objects/ab/%2e%2e%2fx"),
        ] {
            let (status, body) = server.request_status("GET", &path, "");
            assert_eq!(status, 404, "{path}: {body}");
        }
    }

    fn crash_and_resume(name: &str, fault: &str) {
        let reference = {
            let dir = TempDir::new(&format!("{name}-clean"));
            let server = start(&dir, &[reply(TYPE_ERROR), reply(PASSING)]);
            let id = create(&server, &code("write add", 3));
            finished(&server, id)
        };
        let dir = TempDir::new(&format!("{name}-crash"));
        let mut server = start_with_env(
            &dir,
            &[reply(TYPE_ERROR), reply(PASSING)],
            &[("RS3_TEST_FAULT", fault)],
        );
        let id = create(&server, &code("write add", 3));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = server.child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(86), "fault exit status: {status}");
                break;
            }
            assert!(Instant::now() < deadline, "node did not hit {fault}");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(server);

        let db = dir.0.join("rs3.redb");
        let database = rs3::storage::open(&db).unwrap();
        let journal = Journal::new(database.clone()).unwrap();
        let records = journal.read(id).unwrap();
        let (repository, commit) = records
            .iter()
            .find_map(|record| match record {
                Record::CommitIntent {
                    repository, commit, ..
                } => Some((repository.clone(), commit.clone())),
                _ => None,
            })
            .expect("an intent was committed");
        assert!(
            !records
                .iter()
                .any(|record| matches!(record, Record::CommitResult { .. })),
            "no result was committed: {records:?}"
        );
        if fault == "git_after_action" {
            assert_eq!(
                rs3::git::head(&database, &repository).unwrap(),
                Some(commit)
            );
        }
        drop(journal);
        drop(database);

        let again = start(&dir, &[reply(TYPE_ERROR), reply(PASSING)]);
        let goal = finished(&again, id);
        assert_eq!(goal, reference, "{goal}");
        let out = dir.0.join("clone");
        let url = format!("http://127.0.0.1:{}/git/goal-{id}", again.port);
        let run = git(&dir.0, &["clone", &url, out.to_str().unwrap()]);
        assert!(
            run.status.success(),
            "clone failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let count = git(&out, &["rev-list", "--count", "HEAD"]);
        assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "1");
        let head = git(&out, &["rev-parse", "HEAD"]);
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            goal["commit"].as_str().unwrap()
        );
    }

    #[test]
    fn a_crash_after_intent_resumes_with_one_commit() {
        crash_and_resume("git-crash-intent", "git_after_intent");
    }

    #[test]
    fn a_crash_after_action_resumes_with_one_commit() {
        crash_and_resume("git-crash-action", "git_after_action");
    }

    #[test]
    fn a_conflicting_ref_fails_the_goal_with_commit_conflict() {
        let dir = TempDir::new("git-conflict");
        let server = start_with_env(
            &dir,
            &[reply(PASSING)],
            &[("RS3_TEST_FAULT", "git_conflict")],
        );
        let id = create(&server, &code("write add", 1));
        let deadline = Instant::now() + Duration::from_secs(30);
        let goal = loop {
            let goal = get(&server, id);
            if goal["status"] == "failed" {
                break goal;
            }
            assert!(Instant::now() < deadline, "goal never failed: {goal}");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(goal["error"], "commit_conflict", "{goal}");
        assert_eq!(goal["outcome"], "commit_conflict", "{goal}");
        assert_eq!(goal["commit"], Value::Null, "{goal}");
        assert_eq!(goal["repository"], Value::Null, "{goal}");
        let (status, _) = server.request_status("GET", &format!("/git/goal-{id}/info/refs"), "");
        assert_eq!(status, 404);
    }

    fn git_ok(cwd: &Path, args: &[&str]) -> String {
        let out = git(cwd, args);
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("git stdout is UTF-8")
    }

    fn store_head(server: &Server) -> String {
        let (status, body) = server.request_status("GET", "/git/store/info/refs", "");
        assert_eq!(status, 200, "/git/store/info/refs: {body}");
        body.strip_suffix("\trefs/heads/main\n")
            .unwrap_or_else(|| panic!("bad refs body: {body:?}"))
            .to_owned()
    }

    fn clone_store(dir: &TempDir, port: u16, name: &str, commit: &str) -> PathBuf {
        let out = dir.0.join(name);
        let url = format!("http://127.0.0.1:{port}/git/store");
        let run = git(&dir.0, &["clone", &url, out.to_str().unwrap()]);
        assert!(
            run.status.success(),
            "clone through port {port} failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(git_ok(&out, &["rev-parse", "HEAD"]).trim(), commit);
        out
    }

    fn tree_names(clone: &Path) -> Vec<String> {
        git_ok(clone, &["ls-tree", "--name-only", "HEAD"])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn store_history_commits_every_write_and_clones_read_only() {
        let dir = TempDir::new("store-git");
        let server = Server::start(&dir.0, Some(&dir.0.join("rs3.redb")), &[]);

        let (status, body) = server.request_status("POST", "/insert", r#"{"b":"2","a":"1"}"#);
        assert_eq!(status, 200, "{body}");
        let first = store_head(&server);
        assert_eq!(first.len(), 40);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        let clone = clone_store(&dir, server.port, "clone-1", &first);
        assert_eq!(tree_names(&clone), ["a", "b"]);
        assert_eq!(git_ok(&clone, &["show", "HEAD:a"]), "1");
        assert_eq!(git_ok(&clone, &["show", "HEAD:b"]), "2");
        assert_eq!(git_ok(&clone, &["rev-list", "--count", "HEAD"]).trim(), "1");
        assert_eq!(
            git_ok(
                &clone,
                &[
                    "log",
                    "-1",
                    "--format=%an <%ae> %ad|%cn <%ce> %cd",
                    "--date=raw"
                ]
            )
            .trim(),
            "rs3 <rs3@localhost> 0 +0000|rs3 <rs3@localhost> 0 +0000"
        );
        assert_eq!(
            git_ok(&clone, &["log", "-1", "--format=%s"]).trim(),
            "store update"
        );
        assert!(git(&clone, &["status", "--porcelain"]).stdout.is_empty());

        let (status, body) = server.request_status("POST", "/insert", r#"{"a":"10"}"#);
        assert_eq!(status, 200, "{body}");
        let second = store_head(&server);
        assert_ne!(second, first);
        let clone2 = clone_store(&dir, server.port, "clone-2", &second);
        assert_eq!(tree_names(&clone2), ["a", "b"]);
        assert_eq!(git_ok(&clone2, &["show", "HEAD:a"]), "10");
        assert_eq!(git_ok(&clone2, &["show", "HEAD~1:a"]), "1");
        assert_eq!(git_ok(&clone2, &["show", "HEAD:b"]), "2");
        assert_eq!(git_ok(&clone2, &["rev-parse", "HEAD^"]).trim(), first);
        assert_eq!(
            git_ok(&clone2, &["rev-list", "--count", "HEAD"]).trim(),
            "2"
        );

        let (status, body) = server.request_status("DELETE", "/key/b", "");
        assert_eq!((status, body.as_str()), (200, r#""2""#));
        let third = store_head(&server);
        assert_ne!(third, second);
        let clone3 = clone_store(&dir, server.port, "clone-3", &third);
        assert_eq!(tree_names(&clone3), ["a"]);
        assert_eq!(git_ok(&clone3, &["show", "HEAD:a"]), "10");
        assert_eq!(
            git_ok(&clone3, &["rev-list", "--count", "HEAD"]).trim(),
            "3"
        );
        assert_eq!(
            git_ok(&clone3, &["log", "--format=%H"]),
            format!("{third}\n{second}\n{first}\n")
        );
        assert_eq!(
            git_ok(&clone3, &["rev-list", "--max-parents=0", "HEAD"]).trim(),
            first
        );

        // Empty inserts, rejected inserts and deleting a missing key add no commit.
        let (status, body) = server.request_status("POST", "/insert", "{}");
        assert_eq!(status, 200, "{body}");
        assert_eq!(store_head(&server), third);
        let (status, _) = server.request_status("POST", "/insert", r#"{"a":1}"#);
        assert_eq!(status, 422);
        assert_eq!(store_head(&server), third);
        let (status, _) = server.request_status("DELETE", "/key/missing", "");
        assert_eq!(status, 404);
        assert_eq!(store_head(&server), third);

        for method in ["POST", "PUT", "DELETE"] {
            let (status, head, _) = server.request_raw(method, "/git/store/HEAD", "x", None);
            assert_eq!(status, 405, "{method}");
            assert!(
                head.to_ascii_lowercase().contains("allow: get, head"),
                "{head}"
            );
        }
        for path in [
            "/git/nope/info/refs",
            "/git/store/other",
            "/git/store/objects/00/0000000000000000000000000000000000000000",
        ] {
            let (status, body) = server.request_status("GET", path, "");
            assert_eq!(status, 404, "{path}: {body}");
        }
    }

    #[test]
    fn store_history_is_deterministic_and_round_trips_keys_and_values() {
        let dir_a = TempDir::new("store-det-a");
        let dir_b = TempDir::new("store-det-b");
        let a = Server::start(&dir_a.0, Some(&dir_a.0.join("a.redb")), &[]);
        let b = Server::start(&dir_b.0, Some(&dir_b.0.join("b.redb")), &[]);
        let payload = json!({
            "k\"ey": "v\n/x\\é",
            "plain": "1",
            "a-b": "hyphen",
            "../evil": "safe",
            "": "empty"
        })
        .to_string();
        for server in [&a, &b] {
            let (status, body) = server.request_status("POST", "/insert", &payload);
            assert_eq!(status, 200, "{body}");
            let (status, body) = server.request_status("POST", "/insert", r#"{"plain":"2"}"#);
            assert_eq!(status, 200, "{body}");
            let (status, body) = server.request_status("DELETE", "/key/plain", "");
            assert_eq!(status, 200, "{body}");
        }
        let head_a = store_head(&a);
        assert_eq!(head_a, store_head(&b));
        let clone = clone_store(&dir_a, a.port, "det-clone", &head_a);
        let names = tree_names(&clone);
        assert_eq!(names, ["%", "%2E%2E%2Fevil", "a-b", "k%22ey"]);
        assert_eq!(git_ok(&clone, &["show", "HEAD:%"]), "empty");
        assert_eq!(git_ok(&clone, &["show", "HEAD:%2E%2E%2Fevil"]), "safe");
        assert_eq!(git_ok(&clone, &["show", "HEAD:a-b"]), "hyphen");
        assert_eq!(git_ok(&clone, &["show", "HEAD:k%22ey"]), "v\n/x\\é");
        let clone_b = clone_store(&dir_b, b.port, "det-clone-b", &head_a);
        assert_eq!(tree_names(&clone_b), names);
    }

    #[test]
    fn store_git_route_requires_auth_and_a_database() {
        let dir = TempDir::new("store-git-auth");
        let server = Server::start(
            &dir.0,
            Some(&dir.0.join("rs3.redb")),
            &[("AUTH.TOKEN", "s3cr3t")],
        );
        let (status, body) = server.request_status("POST", "/insert", r#"{"a":"1"}"#);
        assert_eq!(status, 200, "{body}");
        let head = store_head(&server);

        let response = server.request_raw("GET", "/git/store/info/refs", "", None);
        assert_eq!(response.0, 401, "{}", response.2);
        assert!(
            response
                .1
                .to_ascii_lowercase()
                .contains("www-authenticate: bearer"),
            "{}",
            response.1
        );
        let parsed: Value = serde_json::from_str(&response.2).unwrap();
        assert_eq!(parsed["error"], "unauthorized");
        assert!(!response.2.contains("s3cr3t"));
        let wrong = server.request_raw("GET", "/git/store/info/refs", "", Some("Bearer wrong"));
        assert_eq!(wrong.0, 401);
        let (status, body) = server.request_status_with_authorization(
            "GET",
            "/git/store/info/refs",
            "",
            Some("Bearer s3cr3t"),
        );
        assert_eq!(status, 200, "{body}");
        assert!(body.contains(&head));
        let (status, _, _) =
            server.request_raw("POST", "/git/store/HEAD", "x", Some("Bearer s3cr3t"));
        assert_eq!(status, 405);

        let memory = TempDir::new("store-git-memory");
        let server = Server::start(&memory.0, None, &[]);
        let (status, body) = server.request_status("GET", "/git/store/info/refs", "");
        assert_eq!(status, 503, "{body}");
        assert!(body.contains("goals_unavailable"), "{body}");
    }
}
