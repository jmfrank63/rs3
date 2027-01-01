//! Git-backed coding goals through the real binary and the real git CLI.
#[cfg(test)]
mod common;

#[cfg(test)]
mod tests {
    use std::path::Path;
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
}
