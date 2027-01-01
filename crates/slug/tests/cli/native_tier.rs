use super::*;

fn traced_run(source: &str, mode: &str, threshold: Option<&str>) -> (String, String) {
    let path = fixture_path(&format!("native-{mode}-{}", threshold.unwrap_or("default")));
    fs::write(&path, source).expect("write native tier fixture");
    let mut command = slug();
    command
        .env("SLUG_NATIVE", mode)
        .env("SLUG_NATIVE_TRACE", "1")
        .arg(&path);
    match threshold {
        Some(threshold) => command.env("SLUG_NATIVE_THRESHOLD", threshold),
        None => command.env_remove("SLUG_NATIVE_THRESHOLD"),
    };
    let output = command.output().expect("run slug");
    fs::remove_file(&path).expect("remove native tier fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    )
}

/// The trace's report of each hot chunk; it also says whether each compiled.
fn hot_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.starts_with("native: hot "))
        .collect()
}

const LOOPS: &str = "val step = fn(value:num):num { value + 1 }\n\
val count = fn(remaining:num, total:num):num {\n\
    if (remaining == 0) { total } else { recur(remaining - 1, step(total)) }\n\
}\n\
val once = fn():num { 7 }\n\
val main = fn() { println(count(50, 0), once()) }\n";

#[test]
fn calls_and_recurs_make_a_chunk_hot_once() {
    let (stdout, stderr) = traced_run(LOOPS, "on", Some("40"));
    assert_eq!(stdout, "50 7\n");
    // `step` is called 50 times and `count` entered once and recurred 50
    // times; each is reported once. `once`, `main`, and the module body
    // stay below 40. Functions bound by `val` are anonymous chunks.
    let hot = hot_lines(&stderr);
    assert_eq!(hot.len(), 2, "{stderr}");
}

#[test]
fn on_compiles_in_the_background_and_then_runs_the_code() {
    // The loop keeps going in the interpreter while `step` and `count`
    // compile on the tier's thread, and enters their code once installed.
    let source = "val step = fn(value:num):num { value + 1 }\n\
                  val count = fn(remaining:num, total:num):num {\n\
                      if (remaining == 0) { total } else { recur(remaining - 1, step(total)) }\n\
                  }\n\
                  val main = fn() { println(count(2000000, 0)) }\n";
    let (stdout, stderr) = traced_run(source, "on", Some("10"));
    assert_eq!(stdout, "2000000\n");
    let summary = stderr
        .lines()
        .find(|line| line.contains(" hot, "))
        .unwrap_or_else(|| panic!("no summary: {stderr}"));
    assert!(summary.contains("2 hot, 2 compiled"), "{stderr}");
    // Far fewer entries than calls: the loop ran in native code.
    let entries: u64 = summary
        .split("; ")
        .nth(1)
        .and_then(|part| part.split(' ').next())
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("no entry count: {summary}"));
    assert!(entries < 100_000, "{summary}");
}

#[test]
fn all_makes_every_entered_chunk_hot_at_its_first_entry() {
    let (stdout, stderr) = traced_run(LOOPS, "all", None);
    assert_eq!(stdout, "50 7\n");
    // The module body and its four functions, each once.
    let hot = hot_lines(&stderr);
    assert_eq!(hot.len(), 5, "{stderr}");
    let mut unique = hot.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 5, "{stderr}");
}

#[test]
fn off_installs_no_tier() {
    let (stdout, stderr) = traced_run(LOOPS, "off", Some("1"));
    assert_eq!(stdout, "50 7\n");
    assert!(stderr.is_empty(), "{stderr}");
}

#[test]
fn a_bad_setting_is_a_startup_error() {
    let path = fixture_path("native-bad");
    fs::write(&path, "val main = fn() { 1 }\n").expect("write fixture");
    let output = slug()
        .env("SLUG_NATIVE", "sometimes")
        .arg(&path)
        .output()
        .expect("run slug");
    fs::remove_file(&path).expect("remove fixture");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("SLUG_NATIVE must be on, all, or off"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn dump_prints_the_ir_of_each_hot_chunk_and_every_chunk_lifts() {
    let path = fixture_path("native-dump");
    fs::write(&path, LOOPS).expect("write native tier fixture");
    let output = slug()
        .env("SLUG_NATIVE", "all")
        .env("SLUG_NATIVE_TRACE", "1")
        .env("SLUG_NATIVE_DUMP", "1")
        .arg(&path)
        .output()
        .expect("run slug");
    fs::remove_file(&path).expect("remove native tier fixture");
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
    assert_eq!(
        stderr.matches("\nfunction ").count() + usize::from(stderr.starts_with("function ")),
        5,
        "{stderr}"
    );
    assert!(stderr.contains("recur("), "{stderr}");
    assert!(!stderr.contains("cannot lift"), "{stderr}");
}

/// Runs `source` interpreted and with every qualifying chunk compiled at
/// its first entry, and requires the same output, errors, and status.
fn same_with_and_without_native_code(kind: &str, source: &str) -> String {
    let path = fixture_path(&format!("native-same-{kind}"));
    fs::write(&path, source).expect("write native tier fixture");
    let run = |mode: &str| {
        slug()
            .env("SLUG_NATIVE", mode)
            .env_remove("SLUG_NATIVE_TRACE")
            .env_remove("SLUG_NATIVE_DUMP")
            .arg(&path)
            .output()
            .expect("run slug")
    };
    let interpreted = run("off");
    let compiled = run("all");
    let traced = slug()
        .env("SLUG_NATIVE", "all")
        .env("SLUG_NATIVE_TRACE", "1")
        .arg(&path)
        .output()
        .expect("run slug");
    fs::remove_file(&path).expect("remove native tier fixture");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert_eq!(
        text(&compiled.stdout),
        text(&interpreted.stdout),
        "{kind}: stdout"
    );
    assert_eq!(
        text(&compiled.stderr),
        text(&interpreted.stderr),
        "{kind}: stderr"
    );
    assert_eq!(
        compiled.status.code(),
        interpreted.status.code(),
        "{kind}: status"
    );
    text(&traced.stderr)
}

#[test]
fn compiled_arithmetic_matches_the_interpreter() {
    let trace = same_with_and_without_native_code(
        "arithmetic",
        "val mix = fn(a:num, b:num):list<num|bool> {\n\
             [a + b, a - b, a * b, a / b, a % b, a == b, a < b, a > b]\n\
         }\n\
         val ints = fn(a:num, b:num):num { a * 3 - b + 7 }\n\
         val floats = fn(a:num, b:num):num { a * 0.5 + b - 0.25 }\n\
         val mixed = fn(a:num, b:num):num { a + b * 2 }\n\
         val compare = fn(a:num, b:num):num { if (a < b) { 1 } else { if (a == b) { 0 } else { -1 } } }\n\
         val compareText = fn(a:str, b:str):num { if (a < b) { 1 } else { if (a == b) { 0 } else { -1 } } }\n\
         val bits = fn(a:num, b:num):num { (a & b) + (a | b) + (a ^ b) + (a << 2) + (b >> 1) }\n\
         val divide = fn(a:num, b:num):num { a / b + a % b }\n\
         val main = fn() {\n\
             println(ints(5, 2), ints(-9, 4), floats(1.5, 2.0), mixed(1, 2.5), mixed(1.5, 2))\n\
             println(compare(1, 2), compare(2, 2), compare(3.5, 2), compareText(\"a\", \"b\"))\n\
             println(bits(12, 10), divide(7, 2), divide(7.5, 2), mix(6, 4))\n\
         }\n",
    );
    assert!(trace.contains("native: compiled"), "{trace}");
}

#[test]
fn compiled_division_and_mixed_numbers_match_the_interpreter() {
    // Exact and inexact integer quotients, mixed operands both ways and
    // against constants, and equality of an integer and a float.
    let trace = same_with_and_without_native_code(
        "division",
        "val divide = fn(a:num, b:num):num { a / b }\n\
         val half = fn(a:num):num { a / 2 }\n\
         val ratio = fn(a:num):num { 1.0 / a }\n\
         val mixed = fn(a:num, b:num):list<num|bool> { [a + b, a - b, a * b, a < b, a > b, a == b] }\n\
         val near = fn(a:num):list<num|bool> { [a + 1, a < 2, a == 2, a == 2.0, a > 1.5] }\n\
         val main = fn() {\n\
             println(divide(12, 4), divide(7, 2), divide(-7, 2), divide(-9223372036854775807 - 1, 2))\n\
             println(divide(7.5, 2), divide(3, 0.5), divide(-1, 3.0), half(9), half(10), half(5.0))\n\
             println(ratio(4), ratio(0.5), ratio(-3))\n\
             println(mixed(1, 2.5), mixed(2.5, 1), mixed(2, 2.0), mixed(-0.0, 0))\n\
             println(near(2), near(2.0), near(1.5))\n\
         }\n",
    );
    assert!(trace.contains("native: compiled"), "{trace}");
    // Each failure stops the program, so each has its own.
    for (kind, body) in [
        ("divide-int-zero", "divide(1, 0)"),
        ("divide-float-zero", "divide(1.5, 0.0)"),
        ("divide-mixed-zero", "divide(1, -0.0)"),
        ("divide-overflow", "divide(-9223372036854775807 - 1, -1)"),
        ("divide-non-finite", "divide(1.0e300, 1.0e-300)"),
    ] {
        same_with_and_without_native_code(
            kind,
            &format!(
                "val divide = fn(a:num, b:num):num {{ a / b }}\n\
                 val main = fn() {{ println({body}) }}\n"
            ),
        );
    }
}

#[test]
fn compiled_reads_of_globals_captures_and_collections_match_the_interpreter() {
    // Module values and variables, a variable changed between reads, a
    // closure's captures, index reads of each kind with constant and value
    // keys, string and function constants, `not`, and negation.
    let trace = same_with_and_without_native_code(
        "reads",
        "val table:map<str, any|nil> = {\"a\": 1, \"b\": [10, 20, 30]}\n\
         var counter = 0\n\
         val bump = fn() { counter = counter + 1 }\n\
         val peek = fn() { counter * 2 }\n\
         val look = fn(key:str):list<any|nil> { [table[key], table[\"a\"], (table.b as list<num>)[1], table[\"missing\"]] }\n\
         val local = fn(items:list<num>, at:num):list<num> { [items[at], items[0], items[-1]] }\n\
         val localText = fn(items:str, at:num):list<str> { [items[at], items[0], items[-1]] }\n\
         val words = fn(name:str):str { if (name == \"x\") { \"is x\" } else { name + \"!\" } }\n\
         val maker = fn(base:num) {\n\
             val items = [base, base + 1]\n\
             fn(offset:num):list<num> { [base + offset, items[offset], items[1]] }\n\
         }\n\
         val invert = fn(value:num):list<bool|num> { [!value, -value] }\n\
         val choose = fn(flag:num):str { if (!(flag > 2)) { \"small\" } else { \"large\" } }\n\
         val pick = fn():fn(num):num { fn(value:num):num { value * 3 } }\n\
         val main = fn() {\n\
             println(look(\"a\"), look(\"b\"), local([4, 5, 6], 1), localText(\"text\", 2))\n\
             println(peek()); bump(); bump(); println(peek())\n\
             println(words(\"x\"), words(\"y\"))\n\
             val add = maker(5)\n\
             println(add(0), add(1))\n\
             println(invert(3), invert(-2.5), invert(0), choose(1), choose(5))\n\
             println(!nil, !false, !\"\", ![], pick()(4))\n\
         }\n",
    );
    // All but `bump` (a global write), `maker` and `pick` (closures),
    // and `main` (calls of closure values) compile.
    let compiled = trace.matches("native: compiled").count();
    assert!(compiled >= 8, "{trace}");
    // Each failure stops the program, so each has its own.
    for (kind, body) in [
        ("index-out-of-range", "read([1, 2], 5)"),
        ("negate-smallest", "flip(-9223372036854775807 - 1)"),
    ] {
        same_with_and_without_native_code(
            kind,
            &format!(
                "val read = fn(items:list<num>, at:num):num {{ items[at] }}\n\
                 val flip = fn(value:num):num {{ -value }}\n\
                 val main = fn() {{ println({body}) }}\n"
            ),
        );
    }
}

#[test]
fn compiled_closures_and_captured_locals_match_the_interpreter() {
    // Closures capturing locals, parameters, and captures; a captured
    // `var` changed before and after the capture, through the closure and
    // around it; a captured parameter of a function that recurs, so each
    // iteration has fresh cells; index reads and arithmetic on captured
    // locals; and a capture written by an inner closure.
    let trace = same_with_and_without_native_code(
        "closures",
        "val counter = fn(start:num):list<num> {\n\
             var count = start\n\
             val bump = fn() { count = count + 1; count }\n\
             bump()\n\
             count = count + 10\n\
             [bump(), count, bump(), count * 2]\n\
         }\n\
         val loop = fn(n:num, total:num, keep:fn():num):list<num> {\n\
             if (n == 0) { [total, keep()] } else {\n\
                 val items = [n, n * 2]\n\
                 val first = fn() { items[0] + n }\n\
                 recur(n - 1, total + first() + items[1], first)\n\
             }\n\
         }\n\
         val nested = fn(x:num):list<num> {\n\
             var total = 0\n\
             val outer = fn(y:num):num {\n\
                 val inner = fn(z:num):num { total = total + x + y + z; total }\n\
                 inner(1)\n\
             }\n\
             outer(2)\n\
             outer(3)\n\
             [total, total + 1]\n\
         }\n\
         val main = fn() {\n\
             var index = 0\n\
             val drive = fn(k:num, sum:num):num {\n\
                 if (k == 0) { sum } else {\n\
                     val c = counter(k)\n\
                     recur(k - 1, sum + c[0] + c[1] + c[2] + c[3] + loop(4, 0, fn() { 0 })[0] + nested(k)[1])\n\
                 }\n\
             }\n\
             println(drive(300, 0), loop(3, 0, fn() { 0 }), nested(5))\n\
         }\n",
    );
    // All but the module body and `inner`, whose `total = total + ...`
    // is a fused update of a capture, compile.
    let compiled = trace.matches("native: compiled").count();
    assert!(compiled >= 8, "{trace}");
}

#[test]
fn compiled_appends_slices_structs_and_copies_match_the_interpreter() {
    // Appends and prepends in a loop, slices of each kind, struct
    // construction and copies, a module variable's struct copied in place,
    // a captured list appended to, and a captured counter updated.
    let trace = same_with_and_without_native_code(
        "operations",
        "enum PointKind { Point { x:num, y:num } }\n\
         enum PlayerKind { Player { name:str, score:num, items:list<num> } }\n\
         var player = PlayerKind.Player { name: \"a\", score: 0, items: [] }\n\
         val build = fn(n:num, acc:list<num>):list<num> { if (n == 0) { acc } else { recur(n - 1, acc :+ n) } }\n\
         val front = fn(n:num, acc:list<num>):list<num> { if (n == 0) { acc } else { recur(n - 1, n +: acc) } }\n\
         val slices = fn(items:list<num>) { [items[1:3], items[2:], items[:2], \"hello\"[1:4]] }\n\
         val point = fn(n:num):PointKind.Point { PointKind.Point { x: n, y: n * 2 } }\n\
         val moved = fn(p:PointKind.Point, n:num):PointKind.Point { p + { x: p.x + n } }\n\
         val award = fn(n:num):num {\n\
             player = player + { score: n }\n\
             player.score\n\
         }\n\
         val gather = fn(n:num) {\n\
             var items:list<num> = []\n\
             var count = 0\n\
             val add = fn(v:num) { items = items :+ v; count = count + 1 }\n\
             val go = fn(k:num):list<num> { if (k == 0) { [len(items), count] } else { add(k); recur(k - 1) } }\n\
             go(n)\n\
         }\n\
         val main = fn() {\n\
             println(len(build(2000, [])), build(5, []), front(4, []))\n\
             println(slices([1, 2, 3, 4, 5]), point(3), moved(point(2), 5))\n\
             val loop = fn(k:num, total:num):num { if (k == 0) { total } else { recur(k - 1, total + award(k)) } }\n\
             println(loop(100, 0), player, gather(50))\n\
         }\n",
    );
    let compiled = trace.matches("native: compiled").count();
    assert!(compiled >= 10, "{trace}");
}

#[test]
fn compiled_code_calls_builtins_and_reports_their_errors_as_the_interpreter_does() {
    // `len` and `println` run once per call from native code, and a
    // builtin's error several compiled frames deep reports with the
    // interpreter's trace.
    let trace = same_with_and_without_native_code(
        "builtins",
        "val count = fn(items) { len(items) + len(\"abc\") }\n\
         val show = fn(n) { println(\"n =\", n); n }\n\
         val deeper = fn(x) { len(x) + 1 }\n\
         val middle = fn(x) { deeper(x) * 2 }\n\
         val loop = fn(k, total) {\n\
             if (k == 0) { total } else { recur(k - 1, total + count([k, k]) + middle([1, 2])) }\n\
         }\n\
         val main = fn() {\n\
             println(loop(200, 0))\n\
             show(1)\n\
             show(2)\n\
             println(middle(5))\n\
         }\n",
    );
    assert!(
        trace.contains("0 calls to functions without native code"),
        "{trace}"
    );
}

#[test]
fn compiled_matches_defaults_throws_and_maps_match_the_interpreter() {
    // `match` with literal, list, rest, map, struct, typed, and wildcard
    // cases; a parameter's default taken and skipped; map literals; and a
    // `throw` reported from compiled code.
    let trace = same_with_and_without_native_code(
        "matches",
        "enum PointKind { Point { x:num, y:num } }\n\
         val describe = fn(v:any|nil):str {\n\
             match v {\n\
                 0 => \"zero\"\n\
                 [a, b] => \"pair $a$b\"\n\
                 [first, ...rest] => \"list $first${len(rest)}\"\n\
                 {\"k\": k} => \"map $k\"\n\
                 p: PointKind.Point => \"point \" + (p.x + p.y)\n\
                 s: str => \"str \" + s\n\
                 _ => \"other\"\n\
             }\n\
         }\n\
         val area = fn(w:num, h:num = 2):num { w * h }\n\
         val build = fn(n:num):map<str, num> { {\"n\": n, \"double\": n * 2} }\n\
         val checked = fn(n:num):num { if (n > 100) { throw \"too big\" } else { n } }\n\
         val loop = fn(k:num, total:num):num {\n\
             if (k == 0) { total } else {\n\
                 recur(k - 1, total + len(describe(k % 4)) + area(k) + area(k, 3) + (build(k)[\"double\"] ?? 0) + checked(k % 50))\n\
             }\n\
         }\n\
         val main = fn() {\n\
             println(loop(300, 0))\n\
             println(describe(0), describe([1, 2]), describe([1, 2, 3]), describe({\"k\": \"v\"}))\n\
             println(describe(PointKind.Point { x: 1, y: 2 }), describe(\"s\"), describe(nil), build(3))\n\
             println(checked(500))\n\
         }\n",
    );
    let compiled = trace.matches("native: compiled").count();
    assert!(compiled >= 6, "{trace}");
    same_with_and_without_native_code(
        "map-repeated-key",
        "val build = fn(k:str):map<str, num> { {k: 1, \"a\": 2} }\n\
         val main = fn() { println(build(\"b\"), build(\"a\")) }\n",
    );
}

#[test]
fn compiled_calls_move_last_reads_and_restore_them_when_declined() {
    // `add` takes the map its caller reads for the last time, and adds to
    // it in place; `keep` reads its map again after the call, so `add` must
    // not change it. `grow`, called without a default that runs code, is
    // declined, and its moved argument goes back for the interpreter to
    // pass.
    let trace = same_with_and_without_native_code(
        "moved-arguments",
        "val grow = fn(m:map<any, num>, k:num, extra:num = k - k):map<any, num> { m + {[k]: k + extra} }\n\
         val add = fn(m:map<any, num>, k:num):map<any, num> { m + {[k]: k} }\n\
         val fill = fn(n:num, m:map<any, num>):map<any, num> {\n\
             if (n == 0) { m } else { recur(n - 1, add(grow(m, n), n + 1000)) }\n\
         }\n\
         val keep = fn(n:num, m:map<any, num>):map<any, num> {\n\
             if (n == 0) { m } else {\n\
                 val bigger = add(m, n)\n\
                 recur(n - 1, if (len(bigger) > len(m) + 1) { bigger } else { m })\n\
             }\n\
         }\n\
         val main = fn() {\n\
             val filled = fill(300, {})\n\
             println(len(filled), filled[7], filled[1007], keep(300, {\"a\": 1}))\n\
         }\n",
    );
    assert!(
        !trace.contains(" 0 calls to functions without native code"),
        "{trace}"
    );
}

#[test]
fn direct_calls_follow_redefinitions_exits_and_the_stack_budget() {
    // `inner`, called directly once its site has a record, exits at its
    // declined call to `area`; `pick` is reassigned, which changes the
    // module table, so its site calls the new function; and `depth`'s
    // direct calls stop at the stack budget, leaving to the interpreter.
    same_with_and_without_native_code(
        "direct-calls",
        "val area = fn(w, h = 2) { w * h }\n\
         val inner = fn(k) { area(k) + 1 }\n\
         val outer = fn(n, t) { if (n == 0) { t } else { recur(n - 1, t + inner(n)) } }\n\
         var pick = fn(x) { x + 1 }\n\
         val use = fn(n, t) { if (n == 0) { t } else { recur(n - 1, t + pick(n)) } }\n\
         val depth = fn(n) { if (n == 0) { 0 } else { 1 + depth(n - 1) } }\n\
         val main = fn() {\n\
             println(outer(300, 0), use(300, 0))\n\
             pick = fn(x) { x * 2 }\n\
             println(use(300, 0), depth(100000))\n\
         }\n",
    );
}

#[test]
fn compiled_remainders_match_the_interpreter() {
    // Integer `%` runs inline: truncated, with the sign of the dividend;
    // `i64::MIN % -1`, floats, and a zero divisor go to the interpreter's
    // operation, the last an error it reports.
    same_with_and_without_native_code(
        "remainders",
        "val check = fn(a, b) { a % b }\n\
         val lcg = fn(i, seed, acc) {\n\
             if (i == 0) { acc } else {\n\
                 val next = (seed * 1103515245 + 12345) % 2147483648\n\
                 recur(i - 1, next, acc + next % 97)\n\
             }\n\
         }\n\
         val main = fn() {\n\
             println(check(7, 3), check(-7, 3), check(7, -3), check(-7, -3))\n\
             println(check(-9223372036854775807 - 1, -1), check(7.5, 2), check(-7, 2.5))\n\
             println(lcg(500, 42, 0))\n\
             println(check(1, 0))\n\
         }\n",
    );
}

#[test]
fn compiled_cleanup_actions_match_the_interpreter() {
    // Deferred actions that compile run without an interpreter frame: one
    // that returns, one that recovers an error with its value, one that
    // leaves to the interpreter at a call (`note` does not compile), and
    // one that throws. Each runs twice, since the first entry compiles it.
    same_with_and_without_native_code(
        "cleanup",
        "var log = []\n\
         val note = fn(entry) { log = log :+ entry }\n\
         val slow = fn(n) {\n\
             defer { note(-n) }\n\
             n * 2\n\
         }\n\
         val recovers = fn(n) {\n\
             defer onerror(err) { err.code + n }\n\
             if (n % 2 == 0) { throw {code: 100} }\n\
             n\n\
         }\n\
         val counts = fn(n) {\n\
             var done = 0\n\
             defer { done = done + 1 }\n\
             defer { note(slow(n)) }\n\
             defer { note(done) }\n\
             n + 1\n\
         }\n\
         val rethrows = fn(n) {\n\
             defer onerror(err) { err.code + n }\n\
             defer { if (n > 2) { throw {code: n * 10} } }\n\
             n\n\
         }\n\
         val main = fn() {\n\
             println(counts(1), counts(2), recovers(3), recovers(4), recovers(5), recovers(6))\n\
             println(rethrows(1), rethrows(2))\n\
             println(log)\n\
             println(counts(3), counts(4))\n\
             rethrows(5)\n\
         }\n",
    );
}

#[test]
fn compiled_parameter_matches_and_pipelines_match_the_interpreter() {
    // A `match` on a function's parameters, as std's `map` and `filter`
    // are written: list items, literals that bind nothing, guards, a map
    // pattern, a pinned operand, and a failure to the interpreter's error.
    // Pipelines with positional arguments call the callee directly, a
    // closure, a module function, or a builtin.
    same_with_and_without_native_code(
        "parameter-matches",
        "val sum = fn(xs, acc) match {\n\
             [[], ...] => acc\n\
             [[h, ...t], ...] => recur(t, acc + h)\n\
         }\n\
         val classify = fn(a, b) match {\n\
             [0, 0] => \"origin\"\n\
             [0, _] => \"y-axis\"\n\
             [_, 0] => \"x-axis\"\n\
             [x, y] if x == y => \"diagonal\"\n\
             [{kind: \"p\", v}, n] => \"point \" + v + \" \" + n\n\
             _ => \"other\"\n\
         }\n\
         val pinned = fn(x, want) match {\n\
             [^want, ...] => \"same\"\n\
             _ => \"different\"\n\
         }\n\
         val add = fn(a, b, c) { a * 100 + b * 10 + c }\n\
         val pipes = fn(n, acc) {\n\
             if (n == 0) { acc } else {\n\
                 recur(n - 1, acc + (n /> add(2, 3)) + ([n, n] /> len()) + (n /> fn(v) { v * 2 }()))\n\
             }\n\
         }\n\
         val main = fn() {\n\
             var out = []\n\
             val go = fn(i) {\n\
                 if (i < 3) {\n\
                     out = out :+ [sum([1, 2, 3, i], 0), classify(0, 0), classify(0, i), classify(i, 0)]\n\
                     out = out :+ [classify(i, i), classify({kind: \"p\", v: i}, 7), classify(\"a\", 1)]\n\
                     out = out :+ [pinned(i, 1), pinned(i, \"1\"), pipes(20, 0)]\n\
                     recur(i + 1)\n\
                 }\n\
             }\n\
             go(0)\n\
             println(out)\n\
             println(sum([1, \"x\"], 0))\n\
         }\n",
    );
}

#[test]
fn calls_that_leave_out_plain_defaults_match_the_interpreter() {
    // Calls that leave out parameters whose defaults are constants or `[]`
    // supply them themselves, from the interpreter and from native code:
    // each call gets its own `[]`, a default that runs code (`b = a + 1`)
    // keeps the general path, a site that alternates full and short calls
    // calls both correctly, and a function with more parameters than
    // native code fills stays correct.
    same_with_and_without_native_code(
        "plain-defaults",
        "val {filter, map} = import(\"slug.std\")\n\
         val grow = fn(n, acc = []) { if (n == 0) { acc } else { recur(n - 1, acc :+ n) } }\n\
         val kinds = fn(a, b = 1, c = \"c\", d = nil, e = true, f = false) { [a, b, c, d, e, f] }\n\
         val computed = fn(a, b = a + 1, c = 0) { [a, b, c] }\n\
         val wide = fn(a, b = 0, c = 0, d = 0, e = 0, f = 0, g = 0, h = 0, i = 0, j = 9) {\n\
             a + b + c + d + e + f + g + h + i + j\n\
         }\n\
         val main = fn() {\n\
             var out = []\n\
             val go = fn(i, total) {\n\
                 if (i < 300) {\n\
                     val xs = [i, i + 1, i + 2]\n\
                     val kept = xs /> filter(fn(x) { x % 2 == 0 }) /> map(fn(x) { x * 10 })\n\
                     val k = if (i % 2 == 0) { kinds(i) } else { kinds(i, 2, \"z\") }\n\
                     val w = if (i % 3 == 0) { wide(i) } else { wide(i, 1, 1, 1, 1, 1, 1, 1, 1, 1) }\n\
                     val first = grow(3)\n\
                     val second = grow(2)\n\
                     if (i % 100 == 0) {\n\
                         out = out :+ [kept, k, w, first, second, computed(i), computed(i, 5)]\n\
                         out = out :+ [kinds(i, c: \"kw\"), grow(1, [0])]\n\
                     }\n\
                     recur(i + 1, total + len(kept) + len(first) + len(second) + w)\n\
                 } else { total }\n\
             }\n\
             println(go(0, 0))\n\
             println(out)\n\
         }\n",
    );
}

#[test]
fn compiled_int_bit_not_variable_writes_and_map_updates_match_the_interpreter() {
    // `int` of integers and floats, `~`, a module variable only ever
    // written by the function that compiles, and a map added to in a loop
    // (in place, its last read moving it).
    let trace = same_with_and_without_native_code(
        "updates",
        "var last = 0\n\
         val note = fn(n:num) { last = n }\n\
         val word = fn(i:num):str { \"w\" + (i * 7) % 13 }\n\
         val count = fn(n:num, counts:map<str, num>):map<str, num> {\n\
             if (n == 0) { counts } else {\n\
                 val key = word(n)\n\
                 val seen = counts[key]\n\
                 note(n)\n\
                 recur(n - 1, counts + {[key]: if (seen == nil) { int(1.9) } else { seen + int(n * 0 + 1) }})\n\
             }\n\
         }\n\
         val flip = fn(n:num):num { ~n }\n\
         val main = fn() {\n\
             val counts = count(500, {})\n\
             println(counts, last, flip(5), flip(-1))\n\
         }\n",
    );
    assert!(trace.matches("native: compiled").count() >= 5, "{trace}");
    for (kind, body) in [
        ("int-out-of-range", "int(1e300)"),
        ("bit-not-of-a-float", "~1.5"),
    ] {
        same_with_and_without_native_code(
            kind,
            &format!(
                "val apply = fn(f:fn():any|nil):any|nil {{ f() }}\n\
                 val main = fn() {{ println(apply(fn() {{ {body} }})) }}\n"
            ),
        );
    }
}

#[test]
fn compiled_interpolation_and_destructuring_match_the_interpreter() {
    // Strings built by interpolation of each kind of value, and `val`
    // destructuring of lists and maps, which matches without branching.
    let trace = same_with_and_without_native_code(
        "interpolation",
        "val describe = fn(n:num, items:list<any|nil>):str {\n\
             val [first, ...rest] = items\n\
             val {name} = {name: \"x\" + n}\n\
             \"$name: $first then ${len(rest)} of $items, ${n * 1.5}, ${n > 2}\"\n\
         }\n\
         val loop = fn(k:num, total:num):num { if (k == 0) { total } else { recur(k - 1, total + len(describe(k, [k, 2, 3]))) } }\n\
         val main = fn() { println(loop(300, 0), describe(4, [nil, \"s\"])) }\n",
    );
    assert!(trace.matches("native: compiled").count() >= 2, "{trace}");
    same_with_and_without_native_code(
        "destructuring-fails",
        "val first = fn(items:list<num>):num { val [a, b] = items\n a + b }\n\
         val main = fn() { println(first([1, 2]), first([1])) }\n",
    );
}

#[test]
fn a_slow_path_value_that_owns_memory_is_counted_and_dropped() {
    // Strings and lists go through the interpreter's own `+`; the loop
    // carries them through `recur` and a join.
    same_with_and_without_native_code(
        "owning",
        "val build = fn(remaining, text, items) {\n\
             if (remaining == 0) { [text, items] } else {\n\
                 recur(remaining - 1, text + \"ab\", if (remaining > 3) { items + [remaining] } else { items })\n\
             }\n\
         }\n\
         val main = fn() { println(build(10, \"\", [])) }\n",
    );
}

#[test]
fn truthiness_matches_the_interpreter() {
    same_with_and_without_native_code(
        "truthiness",
        "val pick = fn(value) { if (value) { 1 } else { 2 } }\n\
         val main = fn() { println(pick(nil), pick(false), pick(true), pick(0), pick(0.0), pick(\"\"), pick([])) }\n",
    );
}

#[test]
fn integer_overflow_in_compiled_code_reports_as_the_interpreter_does() {
    // The overflow happens with the first `recur` argument already on the
    // stack, so leaving native code must hand that value over too.
    let trace = same_with_and_without_native_code(
        "overflow",
        "val grow = fn(remaining:num, value:num):num {\n\
             if (remaining == 0) { value } else { recur(remaining - 1, value * 1000) }\n\
         }\n\
         val main = fn() { println(grow(40, 1)) }\n",
    );
    assert!(trace.contains("native: compiled"), "{trace}");
}

#[test]
fn a_non_finite_float_in_compiled_code_reports_as_the_interpreter_does() {
    same_with_and_without_native_code(
        "non-finite",
        "val grow = fn(remaining:num, value:num):num {\n\
             if (remaining == 0) { value } else { recur(remaining - 1, value * 1.0e100) }\n\
         }\n\
         val main = fn() { println(grow(10, 1.0)) }\n",
    );
}

#[test]
fn a_long_compiled_loop_gives_the_interpreters_result() {
    same_with_and_without_native_code(
        "long-loop",
        "val advance = fn(remaining, position, velocity) {\n\
             if (remaining == 0) { position } else { recur(remaining - 1, position + velocity, velocity + 0.000_001) }\n\
         }\n\
         val count = fn(remaining, total) { if (remaining == 0) { total } else { recur(remaining - 1, total + 3) } }\n\
         val main = fn() { println(advance(100_000, 0.0, 0.01), count(100_000, 0)) }\n",
    );
}

#[test]
fn compiled_calls_give_the_interpreters_results() {
    let trace = same_with_and_without_native_code(
        "calls",
        "val fib = fn(n:num):num { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }\n\
         val twice = fn(value:num):num { value * 2 }\n\
         val both = fn(a:num, b:num):num { twice(a) + twice(b) + fib(5) }\n\
         val twiceText = fn(value:str):str { value * 2 }\n\
         val bothText = fn(a:str, b:str):str { twiceText(a) + twiceText(b) + fib(5) }\n\
         val sum = fn(remaining:num, total:num):num {\n\
             if (remaining == 0) { total } else { recur(remaining - 1, total + both(remaining, 1)) }\n\
         }\n\
         val main = fn() { println(fib(20), sum(1000, 0), bothText(\"a\", \"b\")) }\n",
    );
    assert!(trace.contains("native: compiled"), "{trace}");
}

#[test]
fn a_callee_that_leaves_native_code_takes_its_callers_along() {
    // `show` calls `println`, which native code does not call: it leaves
    // before that call, and `run` and `step` leave after theirs, so the
    // interpreter finishes all three frames.
    same_with_and_without_native_code(
        "cascade",
        "val show = fn(value) { println(value)\n value + 1 }\n\
         val step = fn(value) { show(value * 2) + 1 }\n\
         val run = fn(remaining, total) {\n\
             if (remaining == 0) { total } else { recur(remaining - 1, total + step(remaining)) }\n\
         }\n\
         val main = fn() { println(run(5, 0)) }\n",
    );
}

#[test]
fn an_error_in_a_compiled_callee_reports_as_the_interpreter_does() {
    // The overflow is three native calls deep; the trace names each frame.
    same_with_and_without_native_code(
        "callee-error",
        "val grow = fn(value) { value * 1_000_000_000 }\n\
         val middle = fn(value) { grow(value) + 1 }\n\
         val outer = fn(remaining, value) {\n\
             if (remaining == 0) { value } else { recur(remaining - 1, middle(value)) }\n\
         }\n\
         val main = fn() { println(outer(5, 3)) }\n",
    );
}

#[test]
fn recursion_deeper_than_native_calls_go_continues_in_the_interpreter() {
    same_with_and_without_native_code(
        "deep",
        "val sum = fn(n) { if (n == 0) { 0 } else { n + sum(n - 1) } }\n\
         val main = fn() { println(sum(3000)) }\n",
    );
}

#[test]
fn compiled_module_variable_updates_match_the_interpreter() {
    // Module `var`s updated in place by compiled code: a number, a map
    // merge, a list append, a struct's and a map's field copied with an
    // update, from a spawned task too, and an update that fails.
    same_with_and_without_native_code(
        "module-updates",
        "enum PlayerKind { Player { name:str, memory:map, steps:num } }\n\
         var total = 0\n\
         var seen = {}\n\
         var log = []\n\
         var player = PlayerKind.Player { name: \"p\", memory: {}, steps: 0 }\n\
         var record = {count: 0, tags: []}\n\
         val tick = fn(i) {\n\
             total = total + i\n\
             seen = seen + {[\"k\" + i % 13]: i}\n\
             log = log :+ (i % 7)\n\
             player = player + {memory: player.memory + {[\"m\" + i % 5]: i}}\n\
             record = record + {tags: record.tags :+ (i % 3)}\n\
             total\n\
         }\n\
         val loop = fn(i, acc) { if (i == 0) { acc } else { recur(i - 1, acc + tick(i)) } }\n\
         val bad = fn(v) { log = log + v }\n\
         val main = fn() {\n\
             println(loop(400, 0))\n\
             println(total, len(seen), len(log), player.memory, len(record.tags))\n\
             val forked = spawn { loop(5, 0) }\n\
             println(select { await forked }, total)\n\
             println(bad(\"x\"))\n\
         }\n",
    );
}

#[test]
fn compiled_updates_that_fail_match_the_interpreter() {
    // A module and a captured update that fail: uncaught several calls
    // down, inside a deferred action, in a task and a fork; and recovered,
    // the variable unchanged and a deferred read of the operand intact.
    let shared = "var data = 0x\"00\"\n\
         val push = fn(n:num) { data = data :+ n }\n\
         val counter = fn() {\n\
             var held = 0x\"01\"\n\
             val add = fn(n:num) { held = held :+ n }\n\
             val read = fn() { held }\n\
             {add: add, read: read}\n\
         }\n\
         val c = counter()\n\
         val cpush = fn(n:num) { val add = c.add; add(n) }\n";
    for (name, main) in [
        (
            "module",
            "val mid = fn(n:num) { push(n) }\nval main = fn() { mid(7); mid(300) }\n",
        ),
        (
            "captured",
            "val mid = fn(n:num) { cpush(n) }\nval main = fn() { mid(7); mid(300) }\n",
        ),
        (
            "recovered",
            "val guarded = fn(n:num) {\n\
                 defer onerror(e) { println(\"recovered\", e, data, c.read()) }\n\
                 val k = n + 1\n\
                 defer { println(\"left\", k) }\n\
                 push(k)\n\
                 cpush(k)\n\
             }\n\
             val own = fn(n:num) {\n\
                 var mine = 0x\"02\"\n\
                 val add = fn(v:num) {\n\
                     defer onerror(e) { println(\"inside\", e, mine) }\n\
                     val w = v + 1\n\
                     defer { println(\"operand\", w) }\n\
                     mine = mine :+ w\n\
                 }\n\
                 add(n)\n\
                 println(mine)\n\
             }\n\
             val main = fn() { guarded(1); guarded(400); own(3); own(500) }\n",
        ),
        (
            "deferred",
            "val run = fn(n:num) { defer { push(n) }; println(\"body\") }\n\
             val main = fn() { run(9); run(300) }\n",
        ),
        (
            "task",
            "val run = fn(n:num) { push(n) }\n\
             val main = fn() { val t = spawn { run(300) }; println(select { await t }) }\n",
        ),
        (
            "fork",
            "val run = fn(n:num) { var own = 0x\"\"; val add = fn() { own = own :+ n }; add() }\n\
             val main = fn() { val t = fork { run(300) }; println(select { await t }) }\n",
        ),
    ] {
        same_with_and_without_native_code(&format!("failing-{name}"), &format!("{shared}{main}"));
    }
}

#[test]
fn compiled_deferred_actions_match_the_interpreter() {
    // Functions with deferred actions of each kind: an `onerror` that
    // recovers, one dropped on success,
    // actions in nested blocks, a `return` from inside one, `recur` with
    // actions deferred each iteration, an error passing through a caller's
    // `onerror`, and an error nothing recovers, its cleanup run in each
    // frame it leaves.
    same_with_and_without_native_code(
        "deferred",
        "val log = fn(acc:list<str>, text:str):list<str> { acc :+ text }\n\
var events:list<str> = []\n\
val note = fn(text:str) { events = events :+ text }\n\
val guarded = fn(n:num):num|str {\n\
    defer onerror(err) { match err { {code: c:num} => \"recovered \" + c; _ => throw err } }\n\
    if (n % 5 == 0) { throw {code: n} }\n\
    n * 2\n\
}\n\
val counted = fn(n:num):num {\n\
    var done = 0\n\
    defer { done = done + 1 }\n\
    defer onsuccess { note(\"ok \" + n) }\n\
    defer onerror(err) { note(\"failed \" + n) }\n\
    if (n % 7 == 0) { throw {code: n} }\n\
    n + done\n\
}\n\
val nested = fn(n:num):num {\n\
    val inner = {\n\
        if (n % 2 == 0) { defer { note(\"even block \" + n) }; note(\"in block \" + n) }\n\
        n + 1\n\
    }\n\
    defer onerror(err) { 0 }\n\
    if (n % 3 == 0) { return inner * 10 }\n\
    inner\n\
}\n\
val looping = fn(i:num, total:num):num {\n\
    defer onerror(err) { -1 }\n\
    if (i == 0) { total } else { recur(i - 1, total + (guarded(i) as num)) }\n\
}\n\
val loopingAlways = fn(i:num, total:num):num {\n\
    defer { note(\"iteration \" + i) }\n\
    if (i == 0) { total } else { recur(i - 1, total + i) }\n\
}\n\
val caught = fn(n:num):num|str {\n\
    defer onerror(err) { match err { {code: c:num} => \"caught \" + c; _ => throw err } }\n\
    counted(n)\n\
}\n\
val boom = fn(n:num):num {\n\
    defer { note(\"boom cleanup \" + n) }\n\
    if (n > 2) { throw {code: n} }\n\
    n\n\
}\n\
val deep = fn(n:num):num { defer { note(\"deep \" + n) }; boom(n) + 1 }\n\
val main = fn() {\n\
    val go = fn(i:num, out:list<list<any|nil>>):list<list<any|nil>> {\n\
        if (i < 300) {\n\
            val row = [guarded(i), nested(i), caught(i), looping(4, 0)]\n\
            recur(i + 1, if (i % 50 == 0) { out :+ row } else { out })\n\
        } else { out }\n\
    }\n\
    println(go(0, []))\n\
    println(loopingAlways(3, 0), deep(1))\n\
    println(len(events), events[0:12])\n\
    println(events[len(events) - 3:])\n\
    println(deep(3))\n\
}\n\
",
    );
}

#[test]
fn compiled_deferred_actions_that_leave_match_the_interpreter() {
    // Native code runs deferred actions itself; these leave to the
    // interpreter partway, as one that waits on a task does, with others
    // still to run: at a block's end, a `return`, a `recur`, inside an
    // action with actions of its own, in an `onerror` that recovers, and
    // one that throws, past the actions after it and a caller's
    // `onerror`. The interpreter carries on with the cleanup native code
    // was running.
    let trace = same_with_and_without_native_code(
        "deferred-leaving",
        r#"var events:list<str> = []
val note = fn(text:str) { events = events :+ text }
val interpreted = fn(text:str) {
    val t = spawn { text }
    note(select { await t })
}
val blocks = fn(n:num):num {
    val a = {
        defer { note("block " + n) }
        defer onsuccess { note("block ok " + n) }
        n + 1
    }
    a * 2
}
val early = fn(n:num):num {
    defer { note("outer " + n) }
    {
        defer { note("inner " + n) }
        if (n % 2 == 0) { return n }
    }
    n + 100
}
val looping = fn(i:num, total:num):num {
    defer { note("iteration " + i) }
    if (i == 0) { total } else { recur(i - 1, total + i) }
}
val leaving = fn(n:num):num {
    defer { note("after " + n) }
    defer { interpreted("leaves " + n) }
    defer onsuccess { note("first " + n) }
    n
}
val leavingBlock = fn(n:num):num {
    val v = {
        defer { note("block after " + n) }
        defer { interpreted("block leaves " + n) }
        n * 3
    }
    v + 1
}
val leavingLoop = fn(i:num):str {
    defer { interpreted("loop leaves " + i) }
    defer { note("loop after " + i) }
    if (i == 0) { "done" } else { recur(i - 1) }
}
val nestedAction = fn(n:num):num {
    defer { note("outer after " + n) }
    defer {
        defer { note("inner after " + n) }
        defer { interpreted("inner leaves " + n) }
        note("inner body " + n)
    }
    n
}
val throwing = fn(n:num):any|nil {
    defer onerror(err) { note("onerror " + n) }
    defer { note("still runs " + n) }
    defer { throw {code: n} }
    n
}
val recovering = fn(n:num):str {
    defer onerror(err) {
        defer { note("recover after " + n) }
        defer { interpreted("recover leaves " + n) }
        match err { {code: c:num} => "recovered " + c; _ => throw err }
    }
    throw {code: n}
}
val caller = fn(n:num):any|nil {
    defer onerror(err) { note("caller onerror " + n); match err { {code: c:num} => "caller " + c; _ => throw err } }
    throwing(n)
}
val main = fn() {
    val go = fn(i:num, out:list<list<any|nil>>):list<list<any|nil>> {
        if (i < 60) {
            val row = [blocks(i), early(i), looping(2, 0), leaving(i), leavingBlock(i), leavingLoop(2), nestedAction(i), recovering(i), caller(i)]
            recur(i + 1, if (i % 20 == 0) { out :+ row } else { out })
        } else { out }
    }
    println(go(0, []))
    println(len(events))
    println(events[0:40])
    println(events[len(events) - 30:])
}
"#,
    );
    let left = trace
        .split("deferred actions run, ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|left| left.parse::<u64>().ok())
        .expect("the trace counts deferred actions that left");
    assert!(left > 0, "no action left native code:\n{trace}");
}

#[test]
fn a_function_too_large_for_a_native_frame_stays_interpreted() {
    // A native frame has a slot per value, and the stack budget is checked
    // only at calls, so a frame must stay well within it: with 100,000
    // values, as one diagnostics test has, it was over 2 MiB, past the
    // 1 MiB of a Windows main thread's stack.
    let source = format!("val main = fn() {{ println({}true) }}\n", "!".repeat(5000));
    let trace = same_with_and_without_native_code("too-large", &source);
    assert!(
        trace.contains("a native frame holds"),
        "the function compiled:\n{trace}"
    );
}

#[test]
fn compiled_calls_in_tasks_with_their_own_view_match_the_interpreter() {
    // A spawned task with a `task var` and a fork each have their own view
    // of the module variables. Their compiled loops call module functions,
    // `val`s every view sees as they are, directly; what they read of the
    // `task var` and the `var` stays each task's own. (How many calls are
    // direct depends on when the background compiler finishes.)
    same_with_and_without_native_code(
        "task-views",
        "task var who = \"main\"\n\
         var shared = 10\n\
         val step = fn(n) { n * 3 + 1 }\n\
         val tag = fn(n) { who + \":\" + n }\n\
         val loop = fn(i, total) {\n\
             if (i == 0) { total } else { recur(i - 1, total + step(i) % 7 + shared) }\n\
         }\n\
         val main = fn() {\n\
             val child = spawn {\n\
                 who = \"child\"\n\
                 [loop(2000, 0), tag(1)]\n\
             }\n\
             val forked = fork { [loop(2000, 0), tag(2)] }\n\
             shared = 20\n\
             println(select { await child }, select { await forked }, loop(2000, 0), tag(3))\n\
         }\n",
    );
}

#[test]
fn deep_recursion_in_a_fork_stays_within_its_threads_stack() {
    // Forks run on threads with smaller stacks than the main thread's;
    // native calls stop at their budget and the interpreter goes on.
    same_with_and_without_native_code(
        "deep-fork",
        "val sum = fn(n) { if (n == 0) { 0 } else { n + sum(n - 1) } }\n\
         val main = fn() {\n\
             val a = fork { sum(20000) }\n\
             val b = fork { sum(30000) }\n\
             println(select { await a }, select { await b })\n\
         }\n",
    );
}

#[test]
fn a_fork_cancelled_during_native_recursion_stops() {
    // `fib(60)` would run for hours; its sibling's failure cancels it, and
    // compiled code sees that at its next call as the interpreter would.
    let path = fixture_path("native-cancelled-recursion");
    fs::write(
        &path,
        "val fib = fn(n:num):num { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }\n\
         val main = fn() {\n\
             val run = fn():num {\n\
                 defer onerror(err) { 0 }\n\
                 nursery {\n\
                     fork { fib(60) }\n\
                     fork { select { after 100 }; throw \"stop\" }\n\
                 }\n\
                 1\n\
             }\n\
             println(run())\n\
         }\n",
    )
    .expect("write cancelled recursion source");
    let mut child = slug()
        .env("SLUG_NATIVE", "all")
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run cancelled recursion source");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while child.try_wait().expect("poll slug").is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().expect("stop slug");
            child.wait().expect("reap slug");
            fs::remove_file(&path).expect("remove cancelled recursion source");
            panic!("the cancelled fork kept running");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let output = child.wait_with_output().expect("read slug's output");
    fs::remove_file(path).expect("remove cancelled recursion source");

    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "0\n");
}

#[test]
fn an_error_below_many_native_and_interpreted_frames_reports_as_the_interpreter_does() {
    // The recursion passes the native stack budget several times, so the
    // trace mixes frames rebuilt from native code with interpreted ones.
    same_with_and_without_native_code(
        "deep-error",
        "val down = fn(n, value) { if (n == 0) { value * 9_000_000_000_000_000 } else { 1 + down(n - 1, value) } }\n\
         val main = fn() { println(down(5000, 7)) }\n",
    );
}

#[test]
fn an_imported_var_read_through_the_import_map_gives_its_value() {
    let root = std::env::temp_dir().join(format!("slug-native-import-var-{}", std::process::id()));
    fs::create_dir_all(&root).expect("create fixture directory");
    fs::write(
        root.join("counting.slug"),
        "export var count = 0\nexport val bump = fn() { count = count + 1 }\n",
    )
    .expect("write module");
    fs::write(
        root.join("main.slug"),
        "val counter = import(\"counting\")\n\
         val member = fn():list { [counter.count] }\n\
         val indexed = fn(key:str):list { [counter[key]] }\n\
         println(member(), indexed(\"count\"))\n\
         counter.bump()\n\
         println(member(), indexed(\"count\"))\n",
    )
    .expect("write entry");

    for mode in ["off", "all"] {
        let output = slug()
            .env("SLUG_NATIVE", mode)
            .env_remove("SLUG_NATIVE_THRESHOLD")
            .arg(root.join("main.slug"))
            .output()
            .expect("run slug");
        assert!(
            output.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "[0] [0]\n[1] [1]\n",
            "{mode}"
        );
    }
    fs::remove_dir_all(root).expect("remove fixture directory");
}

#[test]
fn compiled_recur_with_defaults_matches_the_interpreter() {
    // A `recur` re-enters past the defaults and the parameter checks, and
    // writes its arguments where the defaults joined; calls that give all,
    // some, or none of the defaulted arguments start at the entry.
    let trace = same_with_and_without_native_code(
        "recur-defaults",
        "val upto = fn(limit:num, k:num = 0, out:list<num> = []):list<num> {\n\
             if (k == limit) { out } else { recur(limit, k + 1, out :+ k) }\n\
         }\n\
         val shifted = fn(limit:num, step:num = 2, k:num = 1):num {\n\
             if (k > limit) { k } else { recur(limit, step, k + step) }\n\
         }\n\
         val main = fn() {\n\
             println(len(upto(3000)), upto(4), upto(4, 2), upto(4, 1, [9]))\n\
             println(shifted(3000), shifted(10, 3), shifted(10, 3, 5))\n\
         }\n",
    );
    assert!(trace.matches("native: compiled").count() >= 2, "{trace}");
}

#[test]
fn a_compiled_recur_with_defaults_does_not_recheck_its_parameters() {
    // Re-entering at the first instruction would check every parameter on
    // each `recur`, and a list's check reads the whole list: quadratic.
    let path = fixture_path("native-recur-defaults-cost");
    fs::write(
        &path,
        "type Item = {| n: num |}\n\
         val gather = fn(items:list<Item>, k:num = 0, out:list<Item> = []):list<Item> {\n\
             if (k == len(items)) { out } else { recur(items, k + 1, out :+ items[k]) }\n\
         }\n\
         val build = fn(n:num, out:list<Item>):list<Item> {\n\
             if (n == 0) { out } else { recur(n - 1, out :+ {n: n}) }\n\
         }\n\
         val main = fn() { println(len(gather(build(40000, [])))) }\n",
    )
    .expect("write native tier fixture");
    let started = std::time::Instant::now();
    let output = slug()
        .env("SLUG_NATIVE", "all")
        .env_remove("SLUG_NATIVE_TRACE")
        .arg(&path)
        .output()
        .expect("run slug");
    fs::remove_file(&path).expect("remove native tier fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "40000\n");
    // Linear: well under a second. Quadratic checks took minutes.
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn compiled_functions_with_captured_parameters_match_the_interpreter() {
    // A captured parameter is a cell. A proven call and a full `recur` still
    // start past the checks, each with fresh cells: a closure keeps the value
    // of the iteration that made it.
    let trace = same_with_and_without_native_code(
        "captured-parameters",
        "val at = fn(xs:list<num>, i:num):num {\n\
             val get = fn():num { xs[i] }\n\
             get()\n\
         }\n\
         val total = fn(xs:list<num>, i:num, sum:num):num {\n\
             if (i == len(xs)) { sum } else { recur(xs, i + 1, sum + at(xs, i)) }\n\
         }\n\
         val makers = fn(limit:num, k:num, out:list<fn():num>):list<fn():num> {\n\
             if (k == limit) { out } else { recur(limit, k + 1, out :+ fn():num { k }) }\n\
         }\n\
         val scaled = fn(xs:list<num>, by:num = 3, i:num = 0, out:list<num> = []):list<num> {\n\
             val times = fn():num { xs[i] * by }\n\
             if (i == len(xs)) { out } else { recur(xs, by, i + 1, out :+ times()) }\n\
         }\n\
         val build = fn(n:num, out:list<num>):list<num> {\n\
             if (n == 0) { out } else { recur(n - 1, out :+ n) }\n\
         }\n\
         val main = fn() {\n\
             val xs = build(3000, [])\n\
             println(total(xs, 0, 0))\n\
             val made = makers(3000, 0, [])\n\
             println(made[0](), made[1500](), made[2999]())\n\
             println(scaled(xs)[2999], scaled(xs, 5)[0], scaled([1, 2], 2, 1, [9]))\n\
         }\n",
    );
    assert!(trace.matches("native: compiled").count() >= 3, "{trace}");
}

#[test]
fn a_compiled_function_with_captured_parameters_does_not_recheck_them() {
    // Neither a proven call nor a full `recur` may check a list parameter
    // again because a closure captures a parameter: quadratic.
    let path = fixture_path("native-captured-parameters-cost");
    fs::write(
        &path,
        "type Item = {| n: num |}\n\
         val at = fn(items:list<Item>, k:num):num {\n\
             val get = fn():num { items[k].n }\n\
             get()\n\
         }\n\
         val total = fn(items:list<Item>, k:num, sum:num):num {\n\
             val more = fn():bool { k < len(items) }\n\
             if (more()) { recur(items, k + 1, sum + at(items, k)) } else { sum }\n\
         }\n\
         val build = fn(n:num, out:list<Item>):list<Item> {\n\
             if (n == 0) { out } else { recur(n - 1, out :+ {n: 1}) }\n\
         }\n\
         val main = fn() { println(total(build(40000, []), 0, 0)) }\n",
    )
    .expect("write native tier fixture");
    let started = std::time::Instant::now();
    let output = slug()
        .env("SLUG_NATIVE", "all")
        .env_remove("SLUG_NATIVE_TRACE")
        .arg(&path)
        .output()
        .expect("run slug");
    fs::remove_file(&path).expect("remove native tier fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "40000\n");
    // Linear: well under a second. Quadratic checks took minutes.
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn a_recur_after_leaving_compiled_code_does_not_recheck_its_parameters() {
    // `pick` stays interpreted, so compiled `walk` leaves at its first call.
    // The frame, holding a captured local, stays interpreted: a `recur`
    // looking for native code must not send it back to the parameter checks.
    let path = fixture_path("native-recur-left-cost");
    fs::write(
        &path,
        "type Item = {| n: num |}\n\
         val pick = fn(item:Item):Item {\n\
             if (item.n < 0) { throw Error(type = \"a\", msg = \"b\") }\n\
             item\n\
         }\n\
         val walk = fn(items:list<Item>, k:num, out:list<Item>):list<Item> {\n\
             val get = fn():Item { items[k] }\n\
             if (k == len(items)) { out } else { recur(items, k + 1, out :+ pick(get())) }\n\
         }\n\
         val build = fn(n:num, out:list<Item>):list<Item> {\n\
             if (n == 0) { out } else { recur(n - 1, out :+ {n: 1}) }\n\
         }\n\
         val main = fn() { println(len(walk(build(160000, []), 0, []))) }\n",
    )
    .expect("write native tier fixture");
    let started = std::time::Instant::now();
    let output = slug()
        .env("SLUG_NATIVE", "all")
        .env_remove("SLUG_NATIVE_TRACE")
        .arg(&path)
        .output()
        .expect("run slug");
    fs::remove_file(&path).expect("remove native tier fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "160000\n");
    // About a second. Checking on each retry of the compiled code took
    // minutes in a debug build.
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn a_compiled_proven_call_to_a_function_with_defaults_starts_past_the_checks() {
    // Giving every argument skips the defaults and the parameter checks. The
    // arguments must still reach the values read after the defaults join.
    let trace = same_with_and_without_native_code(
        "proven-defaults",
        "val tail = fn(xs:list<str>, from:num = 0, sep:str = \"-\"):str {\n\
             if (from >= len(xs)) { sep } else { xs[from] + sep + tail(xs, from + 1, sep) }\n\
         }\n\
         val main = fn() {\n\
             println(tail([\"a\", \"b\", \"c\"], 0, \"+\"), tail([\"a\", \"b\"], 1), tail([\"a\"]))\n\
         }\n",
    );
    assert!(trace.contains("native: compiled tail"), "{trace}");

    let path = fixture_path("native-proven-defaults-cost");
    fs::write(
        &path,
        "type Item = {| n: num |}\n\
         val get = fn(items:list<Item>, k:num, scale:num = 1):num { items[k].n * scale }\n\
         val total = fn(items:list<Item>, k:num, sum:num):num {\n\
             if (k == len(items)) { sum } else { recur(items, k + 1, sum + get(items, k, 1)) }\n\
         }\n\
         val build = fn(n:num, out:list<Item>):list<Item> {\n\
             if (n == 0) { out } else { recur(n - 1, out :+ {n: 1}) }\n\
         }\n\
         val main = fn() { println(total(build(40000, []), 0, 0)) }\n",
    )
    .expect("write native tier fixture");
    let started = std::time::Instant::now();
    let output = slug()
        .env("SLUG_NATIVE", "all")
        .env_remove("SLUG_NATIVE_TRACE")
        .arg(&path)
        .output()
        .expect("run slug");
    fs::remove_file(&path).expect("remove native tier fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "40000\n");
    // Linear: well under a second. Quadratic checks took minutes.
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn a_function_that_throws_an_error_built_by_name_compiles() {
    let trace = same_with_and_without_native_code(
        "named-error",
        "val half = fn(x:num):num {\n\
             if (x < 0) { throw Error(type = \"math.range\", msg = \"negative: $x\") };\n\
             x / 2\n\
         }\n\
         val main = fn() {\n\
             defer onerror(e) { match e { {type: t:str, msg: m:str} => println(t, m); _ => throw e }; 0 }\n\
             println(half(4))\n\
             half(-1)\n\
         }\n",
    );
    assert!(trace.contains("native: compiled half"), "{trace}");
}

#[test]
fn a_call_that_leaves_out_defaults_binds_them_in_either_tier() {
    let source = "val f = fn(a:num, b:list<num> = [], c:map<str, num> = {}, d:num = 4):num { a + len(b) + len(c) + d }\n\
                  val count = fn(n:num, total:num):num {\n\
                      if (n == 0) { total } else { recur(n - 1, total + f(n) + f(n, [1]) + f(n, [], {k: 1})) }\n\
                  }\n\
                  println(count(50, 0))\n";
    for mode in ["on", "off"] {
        let (stdout, stderr) = traced_run(source, mode, Some("1"));
        // 3 * (1275 + 200), and one each for the given list and map.
        assert_eq!(stdout, "4525\n", "{stderr}");
    }
}

#[test]
fn a_function_left_interpreted_is_told_what_refused_it_and_where() {
    let source = "val greet = fn(name:str, loud:bool = false):str { name }\n\
                  val named = fn(n:num):num {\n\
                      greet(\"a\", loud = true)\n\
                      n\n\
                  }\n\
                  val count = fn(n:num):nil {\n\
                      if (n == 0) { nil } else {\n\
                          named(n)\n\
                          recur(n - 1)\n\
                      }\n\
                  }\n\
                  println(count(50))\n";
    let (stdout, stderr) = traced_run(source, "all", None);
    assert_eq!(stdout, "nil\n", "{stderr}");
    assert!(
        stderr.contains("a call with named or spread arguments, at line 3 column "),
        "{stderr}"
    );
}

#[test]
fn a_length_taken_in_compiled_code_is_the_builtins_and_a_shadowing_len_is_called() {
    let source = "val xs:list<num> = [1, 2]\n\
                  val sizes = fn():list<num> {\n\
                      val given = len\n\
                      [len(\"héllo\"), len(\"\"), len(0x\"0102ff\"), len([]), len(xs), len({a: 1}), given(xs)]\n\
                  }\n\
                  val grown = fn(n:num, out:list<num>):num {\n\
                      if (n == 0) { len(out) } else { recur(n - 1, out + [len(out)]) }\n\
                  }\n\
                  val own = fn():num {\n\
                      val len = fn(x:list<num>):num { 99 }\n\
                      len(xs)\n\
                  }\n\
                  val main = fn() {\n\
                      val forked = fork { [sizes(), [grown(100, []), own()]] }\n\
                      println(sizes(), grown(100, []), own())\n\
                      println(select { await forked })\n\
                  }\n";
    let expected = "[5, 0, 3, 0, 2, 1, 2] 100 99\n[[5, 0, 3, 0, 2, 1, 2], [100, 99]]\n";
    // A module's `len` that is a value, not a function it declares, is read
    // and called as the builtin is, so compiled code must look at it.
    let rebound = "val pick = fn(x:list<num>):num { 99 }\n\
                   val len = pick\n\
                   val size = fn(x:list<num>):num { len(x) }\n\
                   println(size([1, 2]))\n";
    for (source, expected) in [(source, expected), (rebound, "99\n")] {
        for mode in ["off", "all"] {
            let path = fixture_path(&format!("native-length-{mode}"));
            fs::write(&path, source).expect("write native tier fixture");
            let output = slug()
                .env("SLUG_NATIVE", mode)
                .arg(&path)
                .output()
                .expect("run slug");
            fs::remove_file(&path).expect("remove native tier fixture");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                expected,
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn a_fork_stays_native_through_its_own_writes_and_calls_made_outside_it() {
    // A fork may write a `var` it declares, and call a function made outside
    // it that captures only values. Neither may send native code back to the
    // interpreter, which would take every caller with it.
    let source = "val std = import(\"slug.std\")\n\
         val walk = fn(columns:num, k:num, sum:num, f:fn(num):num):num {\n\
             if (k == columns) { sum } else { recur(columns, k + 1, sum + f(k), f) }\n\
         }\n\
         val scaled = fn(by:num):fn(num):num { fn(v:num):num { v * by } }\n\
         val task = fn(rounds:num, outside:fn(num):num):list<num> {\n\
             var seen = 0\n\
             var items:list<num> = []\n\
             var last = 0\n\
             std.each(std.range(rounds), fn(r) {\n\
                 walk(1000, 0, 0, fn(v) { seen = seen + 1; last = outside(v); v })\n\
                 items = items :+ r\n\
             })\n\
             [seen, len(items), last]\n\
         }\n\
         val main = fn() {\n\
             val double = scaled(2)\n\
             val t = fork { task(1000, double) }\n\
             println(select { await t })\n\
         }\n";
    same_with_and_without_native_code("fork-writes", source);
    let (stdout, trace) = traced_run(source, "on", None);
    assert_eq!(stdout, "[1000000, 1000, 1998]\n");
    let entries: u64 = trace
        .split(" entries, ")
        .next()
        .and_then(|before| before.rsplit(' ').next())
        .and_then(|count| count.parse().ok())
        .expect("the trace's summary");
    // A million calls; interpreted callers would enter native code for each.
    assert!(entries < 100_000, "{trace}");
}

#[test]
fn native_code_in_a_fork_still_refuses_a_call_the_interpreter_refuses() {
    // A function from outside the fork that captures a `var` is not entered
    // natively either, even once it is compiled.
    let path = fixture_path("fork-frozen-call");
    fs::write(
        &path,
        "val main = fn() {\n\
             var count = 0\n\
             val read = fn():num { count }\n\
             val loop = fn(k:num, f:fn():num):num { if (k > 0) { f(); recur(k - 1, f) } else { f() } }\n\
             println(loop(5000, read))\n\
             val t = fork { loop(5000, read) }\n\
             println(select { await t })\n\
         }\n",
    )
    .expect("write native tier fixture");
    for mode in ["off", "all"] {
        let output = slug()
            .env("SLUG_NATIVE", mode)
            .env_remove("SLUG_NATIVE_THRESHOLD")
            .arg(&path)
            .output()
            .expect("run slug");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{mode}: {stderr}");
        assert!(
            stderr.contains("a fork cannot call a function made outside it"),
            "{mode}: {stderr}"
        );
    }
    fs::remove_file(path).expect("remove native tier fixture");
}

#[test]
fn compiled_bytes_templates_match_the_interpreter() {
    let trace = same_with_and_without_native_code(
        "bytes-templates",
        "val step = fn(out:bytes, i:num, end:num):bytes {\n\
             if (i == end) { out } else { recur(out + 0x\"${i:u16le}ab${-i:i32be}\", i + 1, end) }\n\
         }\n\
         val main = fn() {\n\
             println(step(0x\"\", 0, 3), len(step(0x\"\", 0, 5000)))\n\
         }\n",
    );
    assert!(trace.contains("native: compiled step"), "{trace}");
}

#[test]
fn a_bytes_template_may_read_the_bytes_it_appends_to() {
    let trace = same_with_and_without_native_code(
        "bytes-template-self",
        "val step = fn(out:bytes, end:num):bytes {\n\
             if (len(out) == end) { out } else { recur(out + 0x\"${len(out):u8}\", end) }\n\
         }\n\
         val main = fn() {\n\
             var kept = 0x\"\"\n\
             val grow = fn(i:num):nil { if (i < 5) { kept = kept + 0x\"${len(kept):u8}\"\n recur(i + 1) } }\n\
             grow(0)\n\
             println(step(0x\"\", 6), kept)\n\
         }\n",
    );
    assert!(trace.contains("native: compiled step"), "{trace}");
}

#[test]
fn a_compiled_bytes_template_fails_as_the_interpreter_does() {
    same_with_and_without_native_code(
        "bytes-template-failure",
        "val step = fn(i:num):num { if (i == 400) { i } else { val b = 0x\"${i:u8}\"\n recur(i + len(b)) } }\n\
         val main = fn() { println(step(0)) }\n",
    );
}

#[test]
fn compiled_bytes_patterns_match_the_interpreter() {
    let trace = same_with_and_without_native_code(
        "bytes-patterns",
        "val sum = fn(data:bytes, at:num, total:num):num {\n\
             match data[at:at + 3] {\n\
                 0x\"${kind:u8}${value:i16le}\" => recur(data, at + 3, total + kind + value)\n\
                 _ => total\n\
             }\n\
         }\n\
         val build = fn(out:bytes, i:num):bytes { if (i == 3000) { out } else { recur(out + 0x\"${i & 255:u8}${-i:i16le}\", i + 1) } }\n\
         val main = fn() { println(sum(build(0x\"\", 0), 0, 0)) }\n",
    );
    assert!(trace.contains("native: compiled sum"), "{trace}");
}
