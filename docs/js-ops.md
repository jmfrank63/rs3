# rs3 JavaScript store ops

`PATCH /key/{key}` runs the value stored under `key` as a JavaScript script on
deno_core 0.413 (an embedded V8). Scripts reach the store through seven ops on
`Deno.core.ops`. Each op's JavaScript name is the name of its Rust function, so
the five store ops are `op_rs3_list`, `op_rs3_get`, `op_rs3_insert`,
`op_rs3_delete` and `op_rs3_patch`. Two more ops, `op_rs3_now()` (the current
time in milliseconds since the Unix epoch) and `op_rs3_random()` (a random
64-bit unsigned integer), take no argument and return decimal strings; they
exist so that script goals can be replayed (see Script goals).

`PATCH /v2/typescript/{key}` runs the stored value as TypeScript instead: the
embedded tsc-rs checker type-checks and transpiles it as one strict ES2022
script, and the emitted JavaScript runs through the same ops, `rs3` facade,
limits, sandbox and cluster path described here. TypeScript types are erased
before execution. The typed script globals are `console` and the `rs3` facade;
the coding-loop `test`, `expect` and `assert` globals are not declared for
PATCH scripts. Type and syntax diagnostics answer 422 `typescript_error`
before any JS job or write runs; runtime errors and limits answer the same
`js_*` errors as JavaScript PATCH.

The same compilation and typed script globals apply to a TypeScript script goal
(`POST /goals` with `{"priority":0,"typescript":"key"}`): the emitted JavaScript
is pinned at creation and then runs through the same ops, `rs3` facade, limits,
sandbox and replay as a JavaScript script goal. Changing or deleting the key
after creation changes nothing, and a missing key or a type/syntax diagnostic
answers 404 `not_found` or 422 `typescript_error` before any goal, JS job or
write happens.

Every op takes and returns strings. Errors are ordinary JavaScript exceptions
that a script can catch with `try`/`catch`. After a nested host fault, every op
throws `Error: internal error` for the rest of the PATCH. After the nesting
depth limit has refused an `op_rs3_patch`, every op throws that same depth
error. After the execution timeout, a V8 heap stop or a client-disconnect
cancellation, every op returns an empty string and touches nothing. An object
or symbol argument still throws its `TypeError`, because arguments are
converted before the stop is checked. See Errors and Sandbox and known limits.

## The rs3 facade

Every runtime (top-level and nested, logged and unlogged) also has a frozen
global `rs3` object over the five store ops:

| Call | Returns |
|------|---------|
| `rs3.get(key)` | the value, exactly like `op_rs3_get(key)` |
| `rs3.delete(key)` | the old value, exactly like `op_rs3_delete(key)` |
| `rs3.patch(key)` | the nested script's result, exactly like `op_rs3_patch(key)` |
| `rs3.list()` | the array parsed from `op_rs3_list()` |
| `rs3.insert(obj)` | takes a plain object of string values (or JSON text), calls `op_rs3_insert(JSON.stringify(obj))` and returns the parsed echo object |

The facade calls the same ops, so errors, depth stops, timeouts, heap limits,
cancellation, cluster commits and script-goal log replay behave identically.
After a quiet stop (timeout, heap stop or cancellation) `rs3.list()` and
`rs3.insert(..)` return the empty string the ops return and write nothing.
The `Deno.core.ops.op_rs3_*` names stay available beside the facade.

## Migrating from the legacy API

rs3 used to run on a 2021 pre-release of deno_core, where scripts first called
a bootstrap function and then reached the store through `Deno.core.opSync`.
Neither exists any more. Rewrite old scripts with this table:

| Old call | New call | Argument | Returns | Throws when |
|----------|----------|----------|---------|-------------|
| `Deno.core.ops();` | delete the statement | none | none | calling it now throws `TypeError: Deno.core.ops is not a function`, because `Deno.core.ops` is a plain object |
| `Deno.core.opSync("rs3_list", "")` | `Deno.core.ops.op_rs3_list()` | none; extra arguments are ignored | the inner `GET /list` text, such as `[{"k" : "v"}]`, sorted by key in byte order; `[]` when the store is empty | after a nested host fault: `Error: internal error` (see Errors); after the depth limit stopped the PATCH: the same depth error; after a timeout, heap stop or cancel: returns an empty string and touches nothing (see Errors) |
| `Deno.core.opSync("rs3_get", key)` | `Deno.core.ops.op_rs3_get(key)` | the key, coerced to a string | the value | the key is missing: `Error` with message `key not found: <key>` (legacy: the server panicked); after a nested host fault: `Error: internal error` (see Errors); after the depth limit stopped the PATCH: the same depth error; after a timeout, heap stop or cancel: returns an empty string and touches nothing (see Errors) |
| `Deno.core.opSync("rs3_insert", json)` | `Deno.core.ops.op_rs3_insert(json)` | a JSON object whose values are all strings, passed as a string | the compact echo, such as `{"k":"v"}` | malformed JSON: `TypeError` whose message starts with `malformed JSON:`; wrong shape: `TypeError` whose message starts with `invalid input:`; nothing is written on error; after a nested host fault: `Error: internal error` (see Errors); after the depth limit stopped the PATCH: the same depth error; after a timeout, heap stop or cancel: returns an empty string and touches nothing (see Errors) |
| `Deno.core.opSync("rs3_delete", key)` | `Deno.core.ops.op_rs3_delete(key)` | the key | the value the key held | the key is missing: `Error` with message `key not found: <key>`; after a nested host fault: `Error: internal error` (see Errors); after the depth limit stopped the PATCH: the same depth error; after a timeout, heap stop or cancel: returns an empty string and touches nothing (see Errors) |
| `Deno.core.opSync("rs3_patch", key)` | `Deno.core.ops.op_rs3_patch(key)` | the key | `String(completion value)` of that key's script, run in a fresh nested runtime | the key is missing; the nested script fails, rethrown as `Error` with the nested message minus its leading `Uncaught `; the calling script used up so much stack that the nested runtime cannot start, thrown as `Error` with the message `RangeError: not enough stack to start a nested script` (a script error, 422 `js_error` when uncaught); the nested runtime hits a host fault, thrown as `Error: internal error`; the whole PATCH then answers 500 even if the script catches it, and every later op throws the same error; the call would nest deeper than the depth limit (4 scripts, counting the PATCHed key), thrown as `Error` with the message `PATCH nesting depth limit (4) exceeded: <key chain>` before the key is read; the whole PATCH then answers 422 `js_depth_limit` even if the script catches it. After a timeout, heap stop or cancel it returns an empty string and runs nothing; the whole PATCH answers 504 `js_timeout`, 422 `js_heap_limit`, or is cancelled |

The legacy `Deno.core.opSync` function no longer exists either, and calling it
throws a `TypeError`. The old example script also called an op named `op_list`
that was never registered. Use `Deno.core.ops.op_rs3_list()` instead.

No compatibility shim, alias or wrapper for the legacy calls is provided. This
table is the migration path.

## Errors

- **Missing key.** `op_rs3_get`, `op_rs3_delete` and `op_rs3_patch` throw a
  plain JavaScript `Error` when the key does not exist. Its message is
  `key not found: ` followed by the key, for example `key not found: nope`.
- **Bad insert input.** `op_rs3_insert` checks the whole body before writing
  anything. Malformed JSON throws a `TypeError` whose message starts with
  `malformed JSON:`. Valid JSON of the wrong shape (not an object, or a value
  that is not a string) throws a `TypeError` whose message starts with
  `invalid input:`, for example
  `invalid input: value for key y must be a string`. Nothing from a rejected
  body is written.
- **Object or symbol arguments.** Passing an object or a symbol where an op
  expects a string throws
  `TypeError: op argument must be a string or another primitive value`. The
  object's own `toString` is never called. To insert an object, pass
  `JSON.stringify(obj)`.
- **All of these can be caught.** For example, the script
  `try { Deno.core.ops.op_rs3_get("nope") } catch (e) { e.message }`
  completes with `key not found: nope`. The caught value is a real `Error`:
  `e instanceof Error` is true, and `e.name` is `Error` or `TypeError`.
- **Why there is no NotFound class.** Bare deno_core registers only the
  built-in classes `Error`, `RangeError`, `ReferenceError`, `SyntaxError`,
  `TypeError` and `URIError`. An op error with any other class name, such as a
  custom `NotFound`, would reach the script as `undefined` instead of an error
  object. That is why a missing key is a plain `Error`.
- **Uncaught errors fail the script.** If the script does not catch an op
  error, the script fails and PATCH answers 422 with the body
  `{"error":"js_error","message":"Uncaught Error: key not found: nope"}`.
- **Nested errors.** When the script run by `op_rs3_patch` fails, the caller
  sees an `Error` carrying the nested message minus its leading `Uncaught `.
  A nested `throw new RangeError("inner boom")` arrives as an `Error` with the
  message `RangeError: inner boom`. A nested missing key arrives as
  `key not found: <key>`.
- **Not enough stack for a nested script.** Every script of a PATCH runs on
  the same thread and shares its stack. A script that recurses close to the
  stack limit and then calls `op_rs3_patch` leaves the nested runtime too
  little stack to start. That is the script's doing, not a server fault: the
  caller sees an `Error` with the message
  `RangeError: not enough stack to start a nested script`, which it can catch
  like any nested error. Uncaught, the PATCH answers 422 `js_error`. So close
  to the limit, the runtime may throw the bare message string instead of an
  `Error` object, because building the error object needs stack too; uncaught,
  the message is then `Uncaught RangeError: not enough stack to start a nested script`.
- **Nested host faults.** If the nested runtime itself fails for any other
  reason, for example because it cannot be created, that is a server fault,
  not a script error.
  The caller sees an `Error` with the fixed message `internal error` and no
  host details. Catching it does not help: once any nested level has hit a
  host fault, the whole PATCH answers 500 (see PATCH results). From then on,
  every op the script calls (`op_rs3_list`, `op_rs3_get`, `op_rs3_insert`,
  `op_rs3_delete` and `op_rs3_patch`) throws the same `Error: internal error`
  without touching the store, so the script cannot make further writes after
  the request has failed. There are no transactions: store writes the script
  made before the fault stay.
- **Depth limit.** `op_rs3_patch` refuses a call that would run more than 4
  scripts deep, counting the PATCHed key, before it reads the next key. It
  throws an `Error` whose message names the key chain, for example
  `PATCH nesting depth limit (4) exceeded: a -> b -> a -> b -> a`. Catching it
  does not help: the whole PATCH answers 422 `js_depth_limit` (see PATCH
  results), and from then on every op throws the same error without touching
  the store. Store writes made before the stop stay.
- **Timeout.** A PATCH whose scripts run longer than 5000 ms is terminated.
  Nothing is thrown that the script could catch. From then on every op returns
  an empty string and writes nothing, and the whole PATCH answers 504
  `js_timeout` (see PATCH results). An object or symbol argument still throws
  its `TypeError`, because arguments are converted before the timeout is
  checked. Store writes made before the stop stay.
- **Heap limit.** Each runtime of a PATCH or script goal has a 64 MiB V8 heap
  limit (`heap_limit_bytes` in `JsSettings`, clamped to at least 8 MiB). A
  script that allocates past it is stopped, nested runtimes included. Every
  later op returns an empty string and writes nothing, and the whole PATCH
  answers 422 `js_heap_limit` with the message
  `script exceeded the 67108864 byte heap limit` (see PATCH results). The
  server process stays alive and the worker serves the next job. Store
  writes made before the stop stay. A script goal that hits the heap limit
  ends `failed` with error `js_heap_limit`.
- **Client disconnect.** If the client closes its connection while its PATCH
  is queued or running, the job is cancelled. A queued job never starts; a
  running script, nested runtimes included, is terminated promptly without
  waiting for the 5000 ms timeout, and the worker serves the next job. Every
  later op returns an empty string and writes nothing. Writes committed
  before the cancellation stay. Cancellation is not logged as a timeout or
  script error, and no response is sent because the client is gone. Script
  goals are not tied to an HTTP client and are not cancelled by it.

## PATCH results

`PATCH /key/{key}` answers the bodies below; `PATCH /v2/key/{key}` answers
`{"key":"<key>","result":"<String(completion value)>"}` on success and the
same error bodies on failure.

- **Success: 200.** The body is the JSON string of `String(completion value)`,
  where the completion value is the value of the script's last expression
  statement:

  | Script ends with | Body |
  |------------------|------|
  | `6*20` | `"120"` |
  | `let a=1;` | `"undefined"` |
  | `({a:1})` | `"[object Object]"` |
  | `Promise.resolve(1)` | `"1"` |
  | `(async () => 6*20)()` | `"120"` |
  | `null` | `"null"` |
  | `Symbol('x')` | `"Symbol(x)"` |
  | an empty script | `"undefined"` |

  Turning the completion value into a string can run the script's own code,
  such as a `toString`, `valueOf` or `Symbol.toPrimitive` method. If that code
  throws, or the value cannot be converted at all (for example
  `Object.create(null)`), the script fails with a 422 as described below.

  A returned Promise (including an `async` function's result) is awaited
  through the microtask queue. A fulfilled value is stringified like a plain
  value. A rejection answers 422 `js_error` with the `Uncaught ...` message of
  the reason, and a promise still pending after the microtask queue drains
  answers 422 `js_error` with `Uncaught Error: promise did not settle` instead
  of hanging. Microtasks run under the same timeout, heap, depth,
  cancellation and host-fault rules, and their ops are logged and replayed for
  script goals.
- **Script error: 422.** A thrown exception, a syntax error, an uncaught op
  error or an exception while converting the completion value to a string
  gives `{"error":"js_error","message":"Uncaught Error: boom"}`. The
  message is the JavaScript exception message. Other examples:
  `Uncaught SyntaxError: Unexpected token ';'`,
  `Uncaught ReferenceError: nope is not defined`, and `Uncaught plain` for
  `throw "plain"`. The stack trace is written to the server's stderr and is
  never returned in a response.
- **Host fault: 500.** If the JS executor is unavailable or a runtime cannot be
  created, the answer is `{"error":"internal","message":"internal error"}`.
  This includes a nested runtime started by `op_rs3_patch` at any depth, even
  when the script caught the error the op threw. A nested runtime that cannot
  start because the calling script used up the stack is a script error
  instead (422 `js_error` when uncaught, see Errors). Writes made before the fault
  stay; ops called after it are refused. The details go to the server log
  only.
- **Depth limit: 422.** A chain of `op_rs3_patch` calls more than 4 scripts
  deep, counting the PATCHed key (a key that patches itself, a cycle of keys,
  or a long chain), answers
  `{"error":"js_depth_limit","message":"PATCH nesting depth limit (4) exceeded: a -> b -> a -> b -> a"}`.
  The message lists the keys from the PATCHed key to the refused one. The
  answer is the same when the script caught the error.
- **Timeout: 504.** A PATCH whose scripts, nested ones included, run longer
  than 5000 ms answers
  `{"error":"js_timeout","message":"script exceeded the 5000 ms execution limit"}`.
  This holds even when the script had already computed a value at the moment
  of the stop.
- **Heap limit: 422.** A PATCH that exceeds the 64 MiB heap limit answers
  `{"error":"js_heap_limit","message":"script exceeded the 67108864 byte heap limit"}`
  (the message names the configured limit in bytes). This holds even when a
  nested runtime hit the limit and the script caught the error.
- **Queue full: 503.** When every JS worker is busy and the
  `queue_capacity` (16 per worker by default) queue slots are full, a new
  PATCH answers
  `{"error":"js_busy","message":"the JS job queue is full"}` immediately,
  runs no script and writes nothing. A queued PATCH whose client stays
  connected waits for room and runs when a worker is free.
- **Missing key: 404.** PATCH of a key that does not exist answers
  `{"error":"not_found","message":"key not found: <key>"}` without running
  anything.

When more than one of these applies to the same PATCH, a host fault (500) wins
over a timeout (504), a timeout wins over the heap limit (422 `js_heap_limit`),
the heap limit wins over the depth limit (422 `js_depth_limit`), and the depth
limit wins over the script's own error (422 `js_error`).

## Runtime model

- Every PATCH runs its script in a fresh runtime on a dedicated `rs3-js`
  thread, never on an HTTP worker. The runtime is dropped when the script
  finishes.
- If the client closes its connection, the job is cancelled (see Errors);
  nested runtimes are terminated together and the worker becomes free for the
  next request.
- Because each script gets its own runtime, top-level `let`, `const`,
  `function` and `class` declarations in two scripts never collide, even when
  one script runs the other through `op_rs3_patch`. Nothing but the store is
  shared between PATCH requests, and nothing survives from one run of a script
  to the next except what it wrote to the store.
- The store is shared. A value written by one script is immediately visible to
  every other script and to the HTTP routes on the same node. In cluster mode
  writes commit through the cluster and every node sees them, for PATCH as for
  a script goal. A PATCH write the cluster cannot take throws
  `Error: unavailable: <reason>`.
- `op_rs3_list()` output is sorted by key in byte order (uppercase before
  lowercase), exactly like `GET /list`, and uses the same text format.

## Arguments and encoding

- String arguments are coerced like JavaScript `String(..)`.
  `Deno.core.ops.op_rs3_get()` with no argument reads the key `undefined`, and
  `op_rs3_get(5)` reads the key `5`. `null` reads `null` and `true` reads
  `true`. Objects and symbols throw a `TypeError` (see Errors). Extra arguments
  are ignored.
- `op_rs3_list()` on an empty store returns `[]`.
- `op_rs3_insert("{}")` returns `{}` and writes nothing.
- Keys and values are exact UTF-8 strings, stored and returned byte for byte
  with no Unicode normalisation. Non-ASCII keys work as script names (a key
  such as `ключ/🔑` can be PATCHed), and error messages keep non-ASCII text,
  for example `key not found: ключ`.

## Sandbox and known limits

- Scripts run in bare deno_core. `fetch`, `require` and `setTimeout` are
  undefined, and there is no file or network access. `console.log(..)` exists
  and writes to the server's stdout, like `Deno.core.print`.
- `Deno.core.print(text)` still works. It writes `text` unchanged (raw,
  unescaped) to the server's stdout, not to the HTTP response. A script can
  therefore print anything there, including text that looks like rs3's own
  output such as the startup banner; under systemd each line becomes a journal
  entry. `Deno.core.print(text, true)` writes to the server's stderr instead.
  There rs3 escapes the text and writes one line per call, prefixed with
  `js stderr: ` (for example `js stderr: "a\nb"`), so a script cannot fake
  rs3's stderr lines. Treat everything a script prints, on either stream, as
  untrusted. Error messages and stack traces of failed scripts are logged to
  stderr in the same escaped form. One exception: when a nested
  `op_rs3_patch` cannot start for lack of stack, V8's own message reporter
  prints a line such as
  `<unknown>:-1: Uncaught RangeError: Maximum call stack size exceeded` to
  stdout, without the `js stderr: ` prefix (the source location varies). It
  goes through C stdio buffering, so under systemd these lines can reach the
  journal late, in batches, or not at all if the process aborts.
- `Deno.core.ops.op_panic` is disabled and throws `Error: op is disabled`,
  because a panic inside an op would abort the whole server. Uncaught, it
  gives a 422 with the message `Uncaught Error: op is disabled`.
- **Nesting depth limit: 4.** The nesting depth is at most 4 scripts,
  counting the PATCHed key (`max_patch_depth` in `JsSettings`), so a script
  may nest `op_rs3_patch` three times. Sibling `op_rs3_patch` calls at the
  same level are not counted; only the timeout bounds them. The next nested
  `op_rs3_patch` is refused
  before the key is read. The thrown `Error` and the 422 `js_depth_limit` body
  carry the key chain, for example
  `PATCH nesting depth limit (4) exceeded: a -> b -> a -> b -> a`. It is a hard
  stop even when the script catches the error: every later op throws the same
  error and touches nothing, and the PATCH answers 422. A self-patching key or
  a cycle of keys therefore costs only a few nested runtimes.
- **Execution timeout: 5000 ms.** Each PATCH may run for 5000 ms
  (`timeout_ms` in `JsSettings`), counted from the moment a JS worker picks
  the request up. Time spent waiting in the queue does not count. After that
  the script, nested scripts included, is terminated, every op returns an
  empty string and writes nothing, and the answer is 504 `js_timeout`. An
  object or symbol argument still throws its `TypeError`, because arguments
  are converted before the timeout is checked. Other routes keep being
  answered, and other PATCH requests too while a JS worker is free (there is
  one worker per available CPU); otherwise they wait in the queue. The worker
  serves the next request normally afterwards. A stall inside the host
  rather than in JavaScript, such as a stdout pipe that nobody drains, cannot
  be terminated: a backstop answers 504 2 s later (7000 ms after pickup), but
  that worker stays busy until the stall ends.
- **V8 heap limit: 64 MiB.** Each runtime has the heap limit
  `heap_limit_bytes` in `JsSettings` (default 64 MiB, clamped to at least
  8 MiB), nested runtimes included. A script that allocates past it, such as
  `let a = []; while (true) a.push(1)`, is stopped and the PATCH answers 422
  `js_heap_limit`; the server process stays alive and the worker serves the
  next request. A script goal fails with `js_heap_limit`.
- **Bounded queue.** The pool queues at most `queue_capacity` jobs (16 per
  worker by default). When the queue is full, a new PATCH answers 503
  `js_busy` immediately instead of waiting; script goals wait for room and
  never fail because the queue is full.
- **Client disconnect.** A closed client connection cancels its queued or
  running PATCH job promptly (see Errors); the worker becomes free and later
  ops touch nothing.
- All these limits are set in code (`JsSettings`) and cannot be set through
  the environment.
- None of these stops rolls anything back. There are no transactions, so
  store writes a script made before a depth stop, timeout, heap stop or
  cancellation stay.

## Worked example

The factorial sample in `requests/fac.js` reads its input with
`Deno.core.ops.op_rs3_get("num")`:

```js
function factorial(n) {
    if (n === 0) {
        return 1;
    }
    return n * factorial(n - 1);
}

let num = Number(Deno.core.ops.op_rs3_get("num").toString());
factorial(num);
```

To run it against a server on localhost:5000:

1. Insert the input: `POST /insert` with the body `{"num":"5"}`.
2. Insert the script: `POST /insert` with the contents of `requests/fac.txt`,
   which holds the same script as a JSON string under the key `fac`.
3. Run it: `PATCH /key/fac` answers 200 with the body `"120"`.

`requests/rs3_http_localhost_5000.http` walks through this and the other
samples as REST-client requests. Their inputs and answers:

| Script (`requests/`) | Input to insert first | PATCH answer |
|---|---|---|
| `fac.txt` | `{"num":"5"}` | `"120"` |
| `sum.txt` | `{"numbers":"1 2 3 4 5 6 7 8 9 10"}` | `"55"` |
| `store.txt` | none | `"{\"res\":\"1111\"}"`, then `GET /key/res` answers `"1111"` |
| `bin.txt` | `{"tree":"8 10 12 5 3 6"}` | `"{\"value\":8,\"left\":{\"value\":5,\"left\":{\"value\":3},\"right\":{\"value\":6}},\"right\":{\"value\":10,\"right\":{\"value\":12}}}"` |

The 2021 `rs3_insert` echo listed keys alphabetically; `op_rs3_insert` now
echoes them in the order of the JSON body.

## Script goals

A script goal (`POST /goals` with `{"priority":0,"script":"<key>"}`, needs
`STORAGE.PATH`) runs the script with the same ops as PATCH, but every op
result is written to the goal's log. After a crash or failover the script runs
again: logged ops return their recorded results without touching the store,
and only new ops run live, so each write is applied once. The script must
therefore make the same op calls in the same order every time. Use
`op_rs3_now()` and `op_rs3_random()` instead of `Date.now()`, `new Date()` or
`Math.random()`, which give different values on a rerun.

A TypeScript script goal (`POST /goals` with `{"priority":0,"typescript":"<key>"}`)
is compiled once at creation with the same rules and typed script globals as
TypeScript PATCH; the emitted JavaScript is pinned in the start record and then
replayed exactly like a JavaScript script goal.

- A rerun that calls a different op, or the same op with different arguments,
  throws `Error: replay diverged`, and the goal fails with `replay_diverged`.
- A goal whose lease another node took over gets `Error: fenced`.
- A goal on a cluster without quorum gets `Error: unavailable` and runs again
  later.
- In a cluster, time spent waiting for the cluster to commit a write does not
  count toward the 5000 ms limit, up to 50 s in total.
- Script goals share the JS workers with PATCH requests.

## Stored scripts after upgrading

Data written by the 2021 version was kept in memory only, so nothing from it
survives the upgrade. Migrate your scripts with the table above and insert
them again. With `STORAGE.PATH` set, scripts you insert now survive restarts;
without it the store still starts empty on every boot.
