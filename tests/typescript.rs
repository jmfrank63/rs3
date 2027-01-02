//! TypeScript PATCH through the embedded tsc-rs checker.
#[cfg(test)]
mod common;

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::common::{Server, TempDir};

    fn start(dir: &TempDir) -> Server {
        Server::start(&dir.0, None, &[])
    }

    fn insert(server: &Server, key: &str, source: &str) {
        let body = json!({ key: source }).to_string();
        let (status, reply) = server.request_status("POST", "/v2/insert", &body);
        assert_eq!(status, 200, "insert {key}: {reply}");
    }

    fn patch_ts(server: &Server, key: &str) -> (u16, String) {
        server.request_status("PATCH", &format!("/v2/typescript/{key}"), "")
    }

    fn parse(body: &str) -> Value {
        serde_json::from_str(body).unwrap_or_else(|e| panic!("not JSON ({e}): {body}"))
    }

    #[test]
    fn a_typescript_script_compiles_and_runs_with_the_typed_facade_and_store_ops() {
        let dir = TempDir::new("ts-run");
        let server = start(&dir);
        insert(
            &server,
            "typed",
            r#"
interface Point { x: number; y: number }
enum Label { Ok = "ok" }
const p: Point = { x: 6, y: 20 };
rs3.insert({ typed: Label.Ok });
console.log("typed", p.x * p.y);
`${p.x * p.y}:${rs3.get("typed")}` as string
"#,
        );
        let (status, body) = patch_ts(&server, "typed");
        assert_eq!(status, 200, "{body}");
        assert_eq!(parse(&body), json!({"key": "typed", "result": "120:ok"}));
        let body = server.request("GET", "/v2/key/typed", "");
        assert_eq!(parse(&body)["value"], "ok");

        // The same value still patches through the JavaScript route when it is plain JS.
        insert(&server, "js", "6 * 20");
        let (status, body) = server.request_status("PATCH", "/v2/key/js", "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(parse(&body), json!({"key": "js", "result": "120"}));
    }

    #[test]
    fn type_and_syntax_diagnostics_answer_typescript_error_and_store_nothing() {
        let dir = TempDir::new("ts-diag");
        let server = start(&dir);
        insert(
            &server,
            "bad-type",
            r#"rs3.insert({ ran: "1" }); const x: number = "a"; x"#,
        );
        let (status, body) = patch_ts(&server, "bad-type");
        assert_eq!(status, 422, "{body}");
        let parsed = parse(&body);
        assert_eq!(parsed["error"], "typescript_error", "{parsed}");
        let message = parsed["message"].as_str().unwrap();
        assert!(message.starts_with("typescript error: "), "{message}");
        assert!(message.contains("TS2322"), "{message}");
        assert!(message.contains(":1:"), "{message}");
        let (status, body) = server.request_status("GET", "/v2/key/ran", "");
        assert_eq!(status, 404, "the refused script ran: {body}");

        insert(&server, "bad-syntax", "const = ;");
        let (status, body) = patch_ts(&server, "bad-syntax");
        assert_eq!(status, 422, "{body}");
        let parsed = parse(&body);
        assert_eq!(parsed["error"], "typescript_error", "{parsed}");
        assert!(
            parsed["message"].as_str().unwrap().contains("TS1"),
            "{parsed}"
        );

        insert(&server, "unknown-name", "missingName + 1");
        let (status, body) = patch_ts(&server, "unknown-name");
        assert_eq!(status, 422, "{body}");
        assert_eq!(parse(&body)["error"], "typescript_error");

        insert(&server, "exact", r#"const x: number = "a";"#);
        let (status, body) = patch_ts(&server, "exact");
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            parse(&body),
            json!({
                "error": "typescript_error",
                "message": "typescript error: /guest.ts:1:7 TS2322: Type 'string' is not assignable to type 'number'."
            })
        );

        insert(
            &server,
            "two",
            r#"const a: number = "a"; const b: string = 1;"#,
        );
        let (status, body) = patch_ts(&server, "two");
        assert_eq!(status, 422, "{body}");
        let message = parse(&body)["message"].as_str().unwrap().to_owned();
        assert_eq!(message.matches("TS2322").count(), 2, "{message}");
        assert!(message.contains("; "), "{message}");

        insert(&server, "guest-helper", r#"test("t", () => {}); 1"#);
        let (status, body) = patch_ts(&server, "guest-helper");
        assert_eq!(status, 422, "{body}");
        let message = parse(&body)["message"].as_str().unwrap().to_owned();
        assert!(message.contains("Cannot find name 'test'"), "{message}");
    }

    #[test]
    fn runtime_errors_missing_keys_and_promises_match_javascript_patch() {
        let dir = TempDir::new("ts-errors");
        let server = start(&dir);
        let (status, body) = patch_ts(&server, "missing");
        assert_eq!(status, 404, "{body}");
        assert_eq!(parse(&body)["error"], "not_found");

        insert(
            &server,
            "throws",
            r#"const n: number = 1; throw new Error("boom")"#,
        );
        let (status, body) = patch_ts(&server, "throws");
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            parse(&body),
            json!({"error": "js_error", "message": "Uncaught Error: boom"})
        );

        insert(&server, "reject", r#"Promise.reject(new Error("nope"))"#);
        let (status, body) = patch_ts(&server, "reject");
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            parse(&body),
            json!({"error": "js_error", "message": "Uncaught Error: nope"})
        );

        insert(&server, "pending", r#"new Promise<number>(() => {})"#);
        let (status, body) = patch_ts(&server, "pending");
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            parse(&body),
            json!({"error": "js_error", "message": "Uncaught Error: promise did not settle"})
        );

        insert(
            &server,
            "async",
            r#"(async (): Promise<number> => 6 * 20)()"#,
        );
        let (status, body) = patch_ts(&server, "async");
        assert_eq!(status, 200, "{body}");
        assert_eq!(parse(&body), json!({"key": "async", "result": "120"}));
    }

    #[test]
    fn typescript_depth_limit_counts_the_key_chain_as_javascript_patch_does() {
        let dir = TempDir::new("ts-depth");
        let server = start(&dir);
        insert(&server, "self", "rs3.patch('self')");
        insert(&server, "entry", r#"rs3.patch("self") as string"#);
        let (status, body) = patch_ts(&server, "entry");
        assert_eq!(status, 422, "{body}");
        let parsed = parse(&body);
        assert_eq!(parsed["error"], "js_depth_limit", "{parsed}");
        assert!(
            parsed["message"]
                .as_str()
                .unwrap()
                .ends_with("entry -> self -> self -> self -> self"),
            "{parsed}"
        );
    }

    #[test]
    fn a_broken_checker_module_answers_500_internal_for_patch_and_goal() {
        let dir = TempDir::new("ts-checker-fault");
        let bad = dir.0.join("bad.wasm");
        std::fs::write(&bad, b"not a wasm module").unwrap();
        let db = dir.0.join("rs3.db");
        let env = [("CHECKER.PATH", bad.to_str().unwrap())];
        let server = Server::start(&dir.0, Some(&db), &env);
        insert(&server, "ts", r#"const n: number = 1; n"#);
        let (status, body) = patch_ts(&server, "ts");
        assert_eq!(status, 500, "{body}");
        assert_eq!(
            parse(&body),
            json!({"error": "internal", "message": "internal error"})
        );
        let (status, body) =
            server.request_status("POST", "/goals", r#"{"priority":0,"typescript":"ts"}"#);
        assert_eq!(status, 500, "{body}");
        assert_eq!(
            parse(&body),
            json!({"error": "internal", "message": "internal error"})
        );
        let (status, body) = server.request_status("GET", "/goals/1", "");
        assert_eq!(status, 404, "{body}");
        assert_eq!(parse(&body)["error"], "not_found");
    }
}
