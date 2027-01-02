//! A script goal through the real binary: kill -9 in the middle of a
//! read-modify-write loop applies each write exactly once.
#[cfg(test)]
mod common;

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use crate::common::{Server, TempDir};

    const ITERATIONS: usize = 300;
    const KILLS: usize = 20;

    /// Each pass reads `count` and `trail`, writes both back in one insert, then
    /// idles a counted spin of plain JS, which logs nothing.
    fn script() -> String {
        format!(
            r#"
        const get = (k) => Deno.core.ops.op_rs3_get(k);
        const insert = (o) => Deno.core.ops.op_rs3_insert(JSON.stringify(o));
        for (let i = 0; i < {ITERATIONS}; i++) {{
            const n = Number(get('count'));
            const t = get('trail');
            insert({{ count: String(n + 1), trail: t + i + ',' }});
            for (let s = 0; s < 1000000; s++) {{}}
        }}
        get('count')
    "#
        )
    }

    fn value(server: &Server, key: &str) -> String {
        let body = server.request("GET", &format!("/key/{key}"), "");
        serde_json::from_str(&body).unwrap_or_else(|_| panic!("no value for {key}: {body}"))
    }

    fn goal(server: &Server, id: u64) -> Value {
        serde_json::from_str(&server.request("GET", &format!("/goals/{id}"), "")).unwrap()
    }

    fn prefix(n: usize) -> String {
        (0..n).map(|i| format!("{i},")).collect()
    }

    /// The writes applied so far, read from the trail written with them.
    fn applied(server: &Server) -> usize {
        let trail = value(server, "trail");
        let n = trail.matches(',').count();
        assert_eq!(trail, prefix(n), "a write was repeated or lost");
        let count: usize = value(server, "count").parse().unwrap();
        assert!(count >= n, "count {count} is behind trail {n}");
        n
    }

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

    #[test]
    fn a_script_killed_at_least_20_times_applies_each_write_exactly_once() {
        let dir = TempDir::new("scripts-kill");
        let db = dir.0.join("rs3.db");
        let mut server = Server::start(&dir.0, Some(&db), &[]);
        let seed = json!({"count": "0", "trail": "", "job": script()}).to_string();
        server.request("POST", "/insert", &seed);
        let created: Value = serde_json::from_str(&server.request(
            "POST",
            "/goals",
            r#"{"priority":0,"script":"job"}"#,
        ))
        .unwrap();
        let id = created["id"].as_u64().unwrap();

        let mut last = 0;
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        for _ in 0..KILLS {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let target = last + 1 + (state % 6) as usize;
            poll("the script to advance", 20, || {
                let n = applied(&server);
                (n >= target).then_some(())
            });
            std::thread::sleep(Duration::from_millis((state >> 20) % 25));
            drop(server);
            server = Server::start(&dir.0, Some(&db), &[]);
            let n = applied(&server);
            assert!(
                n >= target,
                "writes were lost across a kill: {n} < {target}"
            );
            last = n;
        }
        assert_ne!(
            goal(&server, id)["status"],
            "done",
            "finished before the last kill"
        );

        let done = poll("the goal to finish", 30, || {
            let g = goal(&server, id);
            assert_ne!(g["status"], "failed", "{g}");
            (g["status"] == "done").then_some(g)
        });
        assert_eq!(done["output"], ITERATIONS.to_string());
        assert_eq!(value(&server, "count"), ITERATIONS.to_string());
        assert_eq!(value(&server, "trail"), prefix(ITERATIONS));
    }

    /// Writes native time and randomness, branches on them, then keeps writing
    /// so there is time to kill it. A live value on replay changes an op argument.
    const NATIVE: &str = r#"
        const insert = (o) => Deno.core.ops.op_rs3_insert(JSON.stringify(o));
        const a = Date.now(), b = new Date().getTime(), c = Date(), r = Math.random();
        insert({ a: String(a), b: String(b), c, r: String(r) });
        const key = (a % 2 === 0 ? 'even' : 'odd') + (r < 0.5 ? '-low' : '-high');
        for (let i = 0; i < 150; i++) {
            insert({ [key]: String(i) });
            for (let s = 0; s < 3000000; s++) {}
        }
        key
    "#;

    #[test]
    fn a_killed_script_sees_the_same_time_and_randomness_after_replay() {
        let dir = TempDir::new("scripts-native");
        let db = dir.0.join("rs3.db");
        let server = Server::start(&dir.0, Some(&db), &[]);
        let seed = json!({"job": NATIVE}).to_string();
        server.request("POST", "/insert", &seed);
        let created: Value = serde_json::from_str(&server.request(
            "POST",
            "/goals",
            r#"{"priority":0,"script":"job"}"#,
        ))
        .unwrap();
        let id = created["id"].as_u64().unwrap();
        let keys = ["a", "b", "c", "r"];
        poll("the first write", 20, || {
            server
                .request("GET", "/key/r", "")
                .starts_with('"')
                .then_some(())
        });
        let before = keys.map(|k| value(&server, k));
        drop(server);
        std::thread::sleep(Duration::from_millis(100));
        let server = Server::start(&dir.0, Some(&db), &[]);
        let done = poll("the goal to finish", 30, || {
            let g = goal(&server, id);
            assert_ne!(g["status"], "failed", "{g}");
            (g["status"] == "done").then_some(g)
        });
        assert_eq!(keys.map(|k| value(&server, k)), before);
        let key = done["output"].as_str().unwrap();
        assert_eq!(value(&server, key), "149");
    }

    #[test]
    fn a_heap_exhausting_patch_is_422_and_the_node_survives() {
        let dir = TempDir::new("scripts-heap");
        let server = Server::start(&dir.0, None, &[]);
        let pid = server.child.id();
        let grow = "Deno.core.ops.op_rs3_insert('{\"marker\":\"1\"}'); \
                    let a = []; while (true) a.push('x'.repeat(1 << 20))";
        let seed = json!({"grow": grow, "m": "6*20"}).to_string();
        server.request("POST", "/insert", &seed);
        let (status, body) = server.request_status("PATCH", "/key/grow", "");
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            body,
            r#"{"error":"js_heap_limit","message":"script exceeded the 67108864 byte heap limit"}"#
        );
        assert_eq!(value(&server, "marker"), "1");
        assert_eq!(server.child.id(), pid);
        let (status, body) = server.request_status("PATCH", "/key/m", "");
        assert_eq!((status, body.as_str()), (200, "\"120\""));
        assert_eq!(server.request("GET", "/", ""), "\"Welcome to rs3\"");
    }

    #[test]
    fn a_disconnected_patch_client_stops_the_script_and_frees_the_worker() {
        use std::io::Write;
        use std::net::TcpStream;

        let dir = TempDir::new("scripts-disconnect");
        let server = Server::start(&dir.0, None, &[]);
        let script = "Deno.core.ops.op_rs3_insert('{\"started\":\"1\"}'); \
                      const end = Date.now() + 4000; \
                      while (Date.now() < end) {} \
                      Deno.core.ops.op_rs3_insert('{\"finished\":\"1\"}'); 'done'";
        let seed = json!({"job": script, "m": "6*20"}).to_string();
        server.request("POST", "/insert", &seed);
        let mut stream = TcpStream::connect_timeout(
            &(std::net::Ipv4Addr::LOCALHOST, server.port).into(),
            Duration::from_secs(10),
        )
        .expect("connect to rs3");
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(
            stream,
            "PATCH /key/job HTTP/1.1\r\nHost: rs3\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        )
        .unwrap();
        stream.flush().unwrap();
        poll("the script to start", 10, || {
            let (status, body) = server.request_status("GET", "/key/started", "");
            match status {
                200 => {
                    assert_eq!(body, "\"1\"");
                    Some(())
                }
                404 => None,
                other => panic!("unexpected status {other}: {body}"),
            }
        });
        let closed = Instant::now();
        drop(stream);
        let (status, body) = server.request_status("PATCH", "/key/m", "");
        assert_eq!((status, body.as_str()), (200, "\"120\""));
        let elapsed = closed.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "the cancelled script held the worker for {elapsed:?}"
        );
        let (status, body) = server.request_status("GET", "/key/finished", "");
        assert_eq!(status, 404, "finished was written after disconnect: {body}");
    }

    #[test]
    fn a_script_goal_can_use_the_rs3_facade_and_promises() {
        let dir = TempDir::new("scripts-facade");
        let db = dir.0.join("rs3.db");
        let server = Server::start(&dir.0, Some(&db), &[]);
        let script = "Promise.resolve().then(() => { \
                      rs3.insert({ fromFacade: 'yes', count: '1' }); \
                      const n = Number(rs3.get('count')); \
                      rs3.insert({ count: String(n + 1) }); \
                      return rs3.get('count'); })";
        let seed = json!({"job": script}).to_string();
        server.request("POST", "/insert", &seed);
        let created: Value = serde_json::from_str(&server.request(
            "POST",
            "/goals",
            r#"{"priority":0,"script":"job"}"#,
        ))
        .unwrap();
        let id = created["id"].as_u64().unwrap();
        let done = poll("the facade script goal", 30, || {
            let g = goal(&server, id);
            assert_ne!(g["status"], "failed", "{g}");
            (g["status"] == "done").then_some(g)
        });
        assert_eq!(done["output"], "2");
        assert_eq!(value(&server, "count"), "2");
        assert_eq!(value(&server, "fromFacade"), "yes");
    }

    #[test]
    fn a_typescript_script_goal_replays_across_a_restart_and_writes_once() {
        let dir = TempDir::new("scripts-ts-restart");
        let db = dir.0.join("rs3.db");
        let server = Server::start(&dir.0, Some(&db), &[]);
        let iterations = 60usize;
        let job = format!(
            r#"
        const get = (k: string): string => rs3.get(k);
        const insert = (o: {{ [key: string]: string }}): void => {{ rs3.insert(o); }};
        for (let i = 0; i < {iterations}; i++) {{
            const n: number = Number(get('count'));
            const t: string = get('trail');
            insert({{ count: String(n + 1), trail: t + String(i) + ',' }});
            for (let s = 0; s < 1000000; s++) {{}}
        }}
        get('count')
    "#
        );
        let seed = json!({"count": "0", "trail": "", "job": job}).to_string();
        server.request("POST", "/insert", &seed);
        let created: Value = serde_json::from_str(&server.request(
            "POST",
            "/goals",
            r#"{"priority":0,"typescript":"job"}"#,
        ))
        .unwrap();
        let id = created["id"].as_u64().unwrap();
        poll("the TypeScript script to start writing", 20, || {
            (value(&server, "count") != "0").then_some(())
        });
        drop(server);
        let server = Server::start(&dir.0, Some(&db), &[]);
        let done = poll("the TypeScript script goal to finish", 30, || {
            let g = goal(&server, id);
            assert_ne!(g["status"], "failed", "{g}");
            (g["status"] == "done").then_some(g)
        });
        assert_eq!(done["output"], iterations.to_string());
        assert_eq!(value(&server, "count"), iterations.to_string());
        assert_eq!(value(&server, "trail"), prefix(iterations));
    }
}
