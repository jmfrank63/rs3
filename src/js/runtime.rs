//! Runs one script on a fresh `JsRuntime` and stringifies its completion value.
//! This module is free of actix-web.
use std::sync::Arc;

use deno_core::error::{CoreError, CoreErrorKind, JsError};
use deno_core::{JsRuntime, RuntimeOptions, v8};

use super::ops::{ExecCtx, rs3_ext};
use super::{ExecError, Registered};

/// Run `source` as a script named `name` with the store ops bound to `ctx`, and
/// return `String(completion value)`.
///
/// Every call creates one fresh runtime and drops it before returning, so no
/// state leaks between scripts. It must be called on a thread with a tokio
/// runtime entered: deno_core aborts when V8 posts a delayed task without one.
/// A thrown exception, a syntax error, an uncaught op error or an exception
/// while converting the completion value to a string becomes
/// `ExecError::Script` carrying the JS exception message; the stack goes to
/// stderr only.
///
/// A host fault in a nested runtime started by `op_rs3_patch` during this run
/// makes the run answer `ExecError::Internal`, even if the script caught the
/// error the op threw. The detail was logged where the fault happened. A
/// nested runtime that cannot boot because the calling script used up the
/// stack is not a host fault: it fails as `ExecError::Script` with
/// `NESTED_STACK_MESSAGE` (see `boot_failed_for_lack_of_stack`).
///
/// Only a fault recorded while this run was in progress is blamed on it. A
/// fault already recorded when the run started is not. That case is
/// unreachable while every op refuses after a fault (`op_rs3_patch` never
/// starts a nested run once the flag is set, and the top level starts with a
/// fresh job); the check is kept so attribution stays correct if that rule is
/// relaxed.
pub fn run_script(ctx: ExecCtx, name: &str, source: String) -> Result<String, ExecError> {
    let watch = ctx.clone();
    let faulted_before = watch.host_fault();
    let result = run_fresh(ctx, &watch, name, source);
    match result {
        Err(ExecError::Internal(_)) => result,
        _ if !faulted_before && watch.host_fault() => Err(ExecError::Internal(format!(
            "a nested JS runtime failed while running {name:?}"
        ))),
        _ => result,
    }
}

/// Create a runtime, run the script and stringify its completion value.
///
/// `watch` shares the job state with `ctx`, which moves into the runtime.
/// Right after creation the runtime's isolate joins the job's termination
/// group, top-level and nested alike, and leaves it when the runtime is
/// dropped, so the watchdog can terminate every runtime of a timed-out job. A
/// runtime created after the job timed out is terminated at registration.
///
/// A script error is logged only while the job is not stopped: after a
/// timeout, a host fault or a depth stop, a level's script error is almost
/// always the stop rethrown on its way up, the stop itself is logged once
/// elsewhere, and the request's answer (504, 500 or 422 js_depth_limit) is
/// decided by the job's flags either way.
fn run_fresh(
    ctx: ExecCtx,
    watch: &ExecCtx,
    name: &str,
    source: String,
) -> Result<String, ExecError> {
    #[cfg(test)]
    if ctx.fail_runtime_at_depth == Some(ctx.depth) || ctx.fail_runtime_for_key == Some(name) {
        if ctx.fail_runtime_after_timeout {
            // Bounded: the test arms a short timeout, and this gives up after 5 s.
            let give_up = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !ctx.job.timed_out() && std::time::Instant::now() < give_up {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        return Err(ExecError::Internal(
            "cannot create JS runtime: injected test failure".into(),
        ));
    }
    let depth = ctx.depth;
    let logged = ctx.log.is_some();
    let heap_limit_bytes = ctx.heap_limit_bytes;
    let create_params = v8::Isolate::create_params().heap_limits(0, heap_limit_bytes);
    let mut rt = JsRuntime::try_new(RuntimeOptions {
        extensions: vec![rs3_ext::init(ctx)],
        create_params: Some(create_params),
        ..Default::default()
    })
    .map_err(|e| creation_error(watch, depth, name, &e))?;
    let _registered = Registered::new(&watch.job, rt.v8_isolate().thread_safe_handle());
    let heap_job = Arc::clone(&watch.job);
    rt.add_near_heap_limit_callback(move |current_limit, _initial_limit| {
        heap_job.stop_heap();
        // Terminating the isolate does not end the allocation that reached the
        // limit; raising the limit keeps V8 from aborting with a fatal OOM.
        current_limit.saturating_mul(2)
    });
    let script_error = |e: Box<JsError>| {
        // Debug-format the script-controlled name and error text (message and
        // stack) so control characters and newlines cannot forge log lines.
        if !watch.job.stopped() {
            watch.log_error(format_args!("js error in {name:?}: {:?}", e.to_string()));
        }
        ExecError::Script {
            message: e.exception_message.clone(),
        }
    };
    rt.execute_script("ext:rs3/facade.js", FACADE_PRELUDE)
        .map_err(script_error)?;
    if logged {
        // Its own script, so a "use strict" directive in the source still applies.
        rt.execute_script("ext:rs3/native.js", NATIVE_PRELUDE)
            .map_err(script_error)?;
    }
    let global = rt
        .execute_script(name.to_owned(), source)
        .map_err(script_error)?;
    // Read the value in the runtime's own main context; never build a new one.
    let outcome = {
        deno_core::scope!(scope, &mut rt);
        let local = v8::Local::new(scope, global);
        resolve_completion(scope, local)
    };
    match outcome {
        Ok(text) => Ok(text),
        Err(CompletionError::Js(e)) => Err(script_error(e)),
        Err(CompletionError::Unsettled) => {
            let message = "Uncaught Error: promise did not settle";
            if !watch.job.stopped() {
                watch.log_error(format_args!("js error in {name:?}: {message:?}"));
            }
            Err(ExecError::Script {
                message: message.to_owned(),
            })
        }
    }
}

/// Run before a logged script: the clock and `Math.random` read the logged ops,
/// so a replay sees the values the first run saw. Explicit-argument dates keep
/// working natively. The shift keeps the 53 random bits a double holds, so the
/// result stays below 1.
const NATIVE_PRELUDE: &str = r#"(() => {
    const Native = Date, ops = Deno.core.ops;
    const now = () => Number(ops.op_rs3_now());
    function Date_(...args) {
        if (!new.target) return new Native(now()).toString();
        return Reflect.construct(Native, args.length ? args : [now()], new.target);
    }
    Date_.prototype = Native.prototype;
    Native.prototype.constructor = Date_;
    Date_.now = now;
    Date_.UTC = Native.UTC;
    Date_.parse = Native.parse;
    globalThis.Date = Date_;
    Math.random = () => Number(BigInt(ops.op_rs3_random()) >> 11n) / 2 ** 53;
})()"#;

/// Installed in every runtime: the `rs3` facade over the five store ops.
const FACADE_PRELUDE: &str = r#"(() => {
    const ops = Deno.core.ops;
    const parsed = (text) => (text === "" ? "" : JSON.parse(text));
    const facade = {
        list: () => parsed(ops.op_rs3_list()),
        get: (key) => ops.op_rs3_get(key),
        insert: (value) =>
            parsed(ops.op_rs3_insert(typeof value === "string" ? value : JSON.stringify(value))),
        delete: (key) => ops.op_rs3_delete(key),
        patch: (key) => ops.op_rs3_patch(key),
    };
    Object.freeze(facade);
    globalThis.rs3 = facade;
})()"#;

/// The message a script sees when the runtime for its `op_rs3_patch` call
/// cannot boot for lack of stack. `op_rs3_patch` throws it as an `Error`, like
/// a nested `RangeError`; uncaught, the request answers 422 js_error.
pub(crate) const NESTED_STACK_MESSAGE: &str =
    "RangeError: not enough stack to start a nested script";

/// Whether a failed `JsRuntime::try_new` at nesting `depth` is the calling
/// script's doing rather than a host fault: a nested runtime (depth > 0) whose
/// built-in boot JavaScript failed to compile or run.
///
/// Every runtime of a thread shares that thread's V8 stack limit, so a script
/// that recurses close to the limit and then calls `op_rs3_patch` leaves the
/// nested runtime too little stack to run deno_core's built-in boot scripts
/// (`ext:core/00_primordials.js` and the rest). deno_core reports that as a
/// `Parse` or `Execute` error (or `Js` for an exception it captured) and
/// carries no more detail, so the kind is all there is to go on. Those
/// scripts are fixed and run at depth 0 on every request, so at depth > 0 a
/// JS-level boot failure can only come from the stack the caller used up.
/// Every other kind, and any failure at depth 0 (which starts on a fresh
/// worker stack), stays a host fault.
fn boot_failed_for_lack_of_stack(depth: u32, e: &CoreError) -> bool {
    depth > 0
        && matches!(
            &*e.0,
            CoreErrorKind::Parse(_) | CoreErrorKind::Execute(_) | CoreErrorKind::Js(_)
        )
}

/// Map a failed runtime creation to the run's error. A nested runtime that
/// could not boot for lack of stack is a script error (logged like one while
/// the job is not stopped) carrying `NESTED_STACK_MESSAGE` and no host
/// details; everything else is `ExecError::Internal`, a host fault.
fn creation_error(watch: &ExecCtx, depth: u32, name: &str, e: &CoreError) -> ExecError {
    if !boot_failed_for_lack_of_stack(depth, e) {
        return ExecError::Internal(format!("cannot create JS runtime: {e}"));
    }
    if !watch.job.stopped() {
        // Debug-format the script-controlled name so it cannot forge log lines.
        watch.log_error(format_args!(
            "js error in {name:?}: {NESTED_STACK_MESSAGE} ({:?})",
            e.to_string()
        ));
    }
    ExecError::Script {
        message: format!("Uncaught {NESTED_STACK_MESSAGE}"),
    }
}

enum CompletionError {
    /// A thrown exception, rejection or failing `ToString`.
    Js(Box<JsError>),
    /// A promise that stayed pending after the microtask queue drained.
    Unsettled,
}

/// Resolve a script's completion value: a Promise is awaited through the
/// microtask queue, and its fulfilled value is stringified like a plain value.
fn resolve_completion<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<String, CompletionError> {
    if !value.is_promise() {
        return stringify(scope, value).map_err(CompletionError::Js);
    }
    let promise = match v8::Local::<v8::Promise>::try_from(value) {
        Ok(promise) => promise,
        Err(_) => return stringify(scope, value).map_err(CompletionError::Js),
    };
    loop {
        match promise.state() {
            v8::PromiseState::Fulfilled => {
                let result = promise.result(scope);
                return stringify(scope, result).map_err(CompletionError::Js);
            }
            v8::PromiseState::Rejected => {
                promise.mark_as_handled();
                let reason = promise.result(scope);
                return Err(CompletionError::Js(
                    deno_core::error::JsError::from_v8_exception(scope, reason),
                ));
            }
            v8::PromiseState::Pending => {
                scope.perform_microtask_checkpoint();
                if promise.state() == v8::PromiseState::Pending {
                    return Err(CompletionError::Unsettled);
                }
            }
        }
    }
}

/// `String(value)` with JS semantics. A symbol becomes `Symbol(description)`,
/// as `String(..)` does. Any other value goes through `ToString`, which can run
/// user code (`toString`, `valueOf`, `Symbol.toPrimitive`, Proxy traps); an
/// exception there is caught and returned instead of being swallowed.
fn stringify<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<String, Box<JsError>> {
    if let Ok(sym) = v8::Local::<v8::Symbol>::try_from(value) {
        let desc = sym.description(scope);
        // A description is a string or undefined, so this conversion cannot throw.
        let desc = if desc.is_undefined() {
            String::new()
        } else {
            desc.to_rust_string_lossy(scope)
        };
        return Ok(format!("Symbol({desc})"));
    }
    v8::tc_scope!(let tc, scope);
    if let Some(s) = value.to_string(tc) {
        return Ok(s.to_rust_string_lossy(tc));
    }
    let exception = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
    Err(JsError::from_v8_exception(tc, exception))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::js::ops::ExecCtx;
    use crate::js::{ExecError, JobState, block_on, run_js, test_executor};
    use crate::store::Store;

    use super::run_script;

    fn script_err(m: &str) -> Result<String, ExecError> {
        Err(ExecError::Script {
            message: m.to_owned(),
        })
    }

    #[test]
    fn completion_values_are_stringified() {
        let cases = [
            ("6*20", "120"),
            ("let a=1;", "undefined"),
            ("({a:1})", "[object Object]"),
            ("Promise.resolve(1)", "1"),
            ("null", "null"),
            ("'hi'", "hi"),
            ("''", ""),
            ("", "undefined"),
        ];
        for (src, want) in cases {
            assert_eq!(
                run_js(&Store::new(), src),
                Ok(want.to_owned()),
                "source {src:?}"
            );
        }
    }

    #[test]
    fn promises_and_async_functions_resolve_to_their_value() {
        let cases = [
            ("Promise.resolve(6*20)", "120"),
            ("(async () => 6*20)()", "120"),
            ("Promise.resolve(1).then((x) => x + 41)", "42"),
            (
                "(async () => { const a = await Promise.resolve(2); return a * 21 })()",
                "42",
            ),
            ("Promise.resolve('ok').then(() => 'done')", "done"),
        ];
        for (src, want) in cases {
            assert_eq!(
                run_js(&Store::new(), src),
                Ok(want.to_owned()),
                "source {src:?}"
            );
        }
    }

    #[test]
    fn a_promise_callback_can_write_to_the_store() {
        let store = Store::new();
        let source = r#"Promise.resolve().then(() => {
            Deno.core.ops.op_rs3_insert('{"fromPromise":"yes"}');
            return "done";
        })"#;
        assert_eq!(
            block_on(test_executor().execute(store.clone(), "p".into(), source.into())),
            Ok("done".to_owned())
        );
        assert_eq!(store.get("fromPromise"), Ok("yes".to_owned()));
    }

    #[test]
    fn rejected_and_unsettled_promises_are_script_errors() {
        assert_eq!(
            run_js(&Store::new(), "Promise.reject(new Error('boom'))"),
            script_err("Uncaught Error: boom")
        );
        assert_eq!(
            run_js(&Store::new(), "Promise.reject('plain')"),
            script_err("Uncaught plain")
        );
        assert_eq!(
            run_js(&Store::new(), "new Promise(() => {})"),
            script_err("Uncaught Error: promise did not settle")
        );
    }

    #[test]
    fn an_unsettled_promise_logs_one_script_error() {
        let job = Arc::new(JobState::default());
        let ctx = ExecCtx::new(Store::new(), Arc::clone(&job), "p", 4);
        assert_eq!(
            run_script(ctx, "p", "new Promise(() => {})".into()),
            script_err("Uncaught Error: promise did not settle")
        );
        assert_eq!(job.error_log_count(), 1);
        assert!(job.error_lines()[0].contains("promise did not settle"));
    }

    #[test]
    fn rs3_facade_wraps_the_store_ops() {
        let store = Store::new();
        store.insert("k".into(), "v".into());
        let run = |src: &str| {
            block_on(test_executor().execute(store.clone(), "f".into(), src.to_owned()))
        };
        assert_eq!(run("rs3.get('k')"), Ok("v".to_owned()));
        assert_eq!(run("rs3.list().length"), Ok("1".to_owned()));
        assert_eq!(
            run("JSON.stringify(rs3.list())"),
            Ok(r#"[{"k":"v"}]"#.to_owned())
        );
        assert_eq!(
            run("JSON.stringify(rs3.insert({a: '1'}))"),
            Ok(r#"{"a":"1"}"#.to_owned())
        );
        assert_eq!(
            run("JSON.stringify(rs3.insert('{\"b\":\"2\"}'))"),
            Ok(r#"{"b":"2"}"#.to_owned())
        );
        assert_eq!(run("rs3.delete('a')"), Ok("1".to_owned()));
        assert_eq!(run("Deno.core.ops.op_rs3_get('b')"), Ok("2".to_owned()));
        store.insert("nested".into(), "rs3.get('k')".into());
        assert_eq!(run("rs3.patch('nested')"), Ok("v".to_owned()));
        assert_eq!(store.get("b"), Ok("2".to_owned()));
    }

    #[test]
    fn symbol_completion_values_match_js_string() {
        let cases = [
            ("Symbol('x')", "Symbol(x)"),
            ("Symbol()", "Symbol()"),
            ("Symbol('')", "Symbol()"),
            ("Symbol.iterator", "Symbol(Symbol.iterator)"),
        ];
        for (src, want) in cases {
            assert_eq!(
                run_js(&Store::new(), src),
                Ok(want.to_owned()),
                "source {src:?}"
            );
        }
    }

    #[test]
    fn exception_while_stringifying_is_a_script_error() {
        assert_eq!(
            run_js(&Store::new(), "({ toString() { throw new Error('x') } })"),
            script_err("Uncaught Error: x")
        );
        for src in [
            "Object.create(null)",
            "({ [Symbol.toPrimitive]() { return Symbol() } })",
            "Object(Symbol('x'))",
        ] {
            match run_js(&Store::new(), src) {
                Err(ExecError::Script { message }) => {
                    assert!(
                        message.starts_with("Uncaught TypeError"),
                        "{src}: {message}"
                    )
                }
                other => panic!("{src}: expected a script error, got {other:?}"),
            }
        }
    }

    #[test]
    fn stringifying_runs_user_code_whose_writes_stay() {
        let store = Store::new();
        let src =
            r#"({ toString() { Deno.core.ops.op_rs3_insert('{"seen":"1"}'); return 'ok' } })"#;
        assert_eq!(run_js(&store, src), Ok("ok".to_owned()));
        assert_eq!(store.get("seen"), Ok("1".to_owned()));
    }

    #[test]
    fn thrown_errors_become_script_errors() {
        let store = Store::new();
        assert_eq!(
            run_js(&store, "throw new Error('boom')"),
            script_err("Uncaught Error: boom")
        );
        match run_js(&store, "let = ;") {
            Err(ExecError::Script { message }) => {
                assert!(message.starts_with("Uncaught SyntaxError"), "{message}")
            }
            other => panic!("expected a syntax error, got {other:?}"),
        }
        assert_eq!(
            run_js(&store, "nope"),
            script_err("Uncaught ReferenceError: nope is not defined")
        );
        assert_eq!(
            run_js(&store, "throw 'plain'"),
            script_err("Uncaught plain")
        );
    }

    #[test]
    fn error_messages_keep_non_ascii() {
        assert_eq!(
            run_js(&Store::new(), "throw new Error('ключ ✓')"),
            script_err("Uncaught Error: ключ ✓")
        );
    }

    #[test]
    fn non_ascii_script_name_runs() {
        assert_eq!(
            block_on(test_executor().execute(Store::new(), "ключ/🔑".into(), "1+1".into())),
            Ok("2".to_owned())
        );
    }

    #[test]
    fn only_a_nested_js_boot_failure_is_blamed_on_the_stack() {
        use deno_core::ascii_str;
        use deno_core::error::{
            CoreError, CoreErrorKind, CoreModuleExecuteError, CoreModuleParseError,
        };

        use super::boot_failed_for_lack_of_stack as lack_of_stack;

        let parse = || {
            CoreError::from(CoreModuleParseError(ascii_str!(
                "ext:core/00_primordials.js"
            )))
        };
        let execute = || {
            CoreError::from(CoreModuleExecuteError(ascii_str!(
                "ext:core/00_primordials.js"
            )))
        };
        // The boot scripts failing in a nested runtime: the caller's stack.
        assert!(lack_of_stack(1, &parse()));
        assert!(lack_of_stack(3, &execute()));
        // At depth 0 the runtime starts on a fresh worker stack: a host fault.
        assert!(!lack_of_stack(0, &parse()));
        assert!(!lack_of_stack(0, &execute()));
        // Failures that are not JavaScript stay host faults at any depth.
        let io = CoreError::from(CoreErrorKind::Io(std::io::Error::other("x")));
        assert!(!lack_of_stack(1, &io));
        assert!(!lack_of_stack(1, &CoreError::from(CoreErrorKind::TLA)));
    }

    #[test]
    fn deep_js_recursion_is_a_catchable_range_error() {
        let src = "function f(n) { return f(n + 1) + 1; } \
                   try { f(0); 'no throw' } catch (e) { e instanceof RangeError }";
        assert_eq!(run_js(&Store::new(), src), Ok("true".to_owned()));
    }
}
