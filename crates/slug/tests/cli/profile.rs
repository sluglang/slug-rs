use super::*;

/// A program that spends its time in one function, over several lines.
fn busy(iterations: u64) -> String {
    format!(
        "val work = fn(n:num, total:num):num {{\n\
    if (n == 0) {{\n\
        total\n\
    }} else {{\n\
        recur(n - 1, total + n % 7)\n\
    }}\n\
}}\n\
println(work({iterations}, 0))\n"
    )
}

fn profile_path(kind: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "slug-cli-profile-{kind}-{}.folded",
        std::process::id()
    ))
}

fn run_profiled(kind: &str, source: &str, native: &str) -> (std::process::Output, String) {
    let program = fixture_path(&format!("profile-{kind}"));
    let profile = profile_path(kind);
    fs::write(&program, source).expect("write profile fixture");
    let _ = fs::remove_file(&profile);
    let output = slug()
        .env("SLUG_NATIVE", native)
        .env("SLUG_PROFILE", &profile)
        .env("SLUG_PROFILE_PERIOD_US", "200")
        .arg(&program)
        .output()
        .expect("run slug");
    fs::remove_file(&program).expect("remove profile fixture");
    let text = fs::read_to_string(&profile).unwrap_or_default();
    let _ = fs::remove_file(&profile);
    (output, text)
}

/// The microseconds of the folded lines that satisfy `keep`.
fn micros(profile: &str, keep: impl Fn(&str) -> bool) -> u64 {
    profile
        .lines()
        .filter(|line| keep(line))
        .map(|line| {
            line.rsplit(' ')
                .next()
                .and_then(|count| count.parse::<u64>().ok())
                .expect("a line ends in its time")
        })
        .sum()
}

#[test]
fn a_profile_accounts_for_the_run_and_leaves_the_output_alone() {
    let source = busy(3_000_000);
    let program = fixture_path("profile-plain-run");
    fs::write(&program, &source).expect("write fixture");
    let plain = slug()
        .env("SLUG_NATIVE", "off")
        .arg(&program)
        .output()
        .expect("run slug");
    fs::remove_file(&program).expect("remove fixture");
    let started = std::time::Instant::now();
    let (profiled, profile) = run_profiled("plain", &source, "off");
    let wall = u64::try_from(started.elapsed().as_micros()).expect("a short run");
    assert!(
        profiled.status.success(),
        "{}",
        String::from_utf8_lossy(&profiled.stderr)
    );
    assert_eq!(profiled.stdout, plain.stdout);
    let total = micros(&profile, |_| true);
    // The samples add up to about the time the run took: all of it is
    // somewhere, and none twice. The process also starts and stops outside
    // the profile, so it is a little under.
    assert!(
        total * 10 >= wall * 5 && total <= wall,
        "{total} us of {wall} us: {profile}"
    );
    // Interpreted code is checked at every call and `recur`, so it is not
    // unseen: a loop that went unseen was all of the run. A busy machine
    // deschedules the process while the clock runs, which is unseen time the
    // profile rightly reports, as much as 26% of it on CI's runners, so the
    // bound is half.
    let unseen = micros(&profile, |line| line.contains("(unattributed)"));
    assert!(
        unseen * 2 <= total,
        "{unseen} us of {total} us unattributed: {profile}"
    );
}

#[test]
fn an_uncaught_error_still_leaves_a_profile() {
    let source = "val work = fn(n:num):num {\n\
        if (n == 0) {\n\
            throw Error(type = \"boom\", msg = \"late\")\n\
        } else {\n\
            work(n - 1)\n\
        }\n\
    }\n\
    work(200000)\n";
    let (output, profile) = run_profiled("error", source, "off");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("boom"));
    assert!(micros(&profile, |_| true) > 0, "{profile:?}");
}

#[cfg(feature = "native")]
#[test]
fn a_native_loop_stays_native_while_it_is_profiled() {
    let (output, profile) = run_profiled("native", &busy(600_000_000), "on");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let native = micros(&profile, |line| line.contains("[native tier]"));
    // Time nobody saw is a gap in the profile, not interpreted time: a loaded
    // machine delays the timer, and it says nothing of the tier.
    let interpreted = micros(&profile, |line| {
        !line.contains("[native tier]") && !line.contains("(unattributed)")
    });
    // Profiling would settle the loop into the interpreter if its exits for
    // samples counted against it, and then almost none of it would be native.
    assert!(
        native >= interpreted * 4 && native > 0,
        "{native} us native, {interpreted} us interpreted: {profile}"
    );
}

#[test]
fn imports_and_waits_are_their_own_entries() {
    let source = "val once = fn():num {\n\
    val m = import(\"slug.string\")\n\
    1\n\
}\n\
val many = fn(n:num, acc:num):num {\n\
    if (n == 0) { acc } else { recur(n - 1, acc + once()) }\n\
}\n\
println(many(20000, 0))\n\
select { after 120 }\n";
    let (output, profile) = run_profiled("states", source, "off");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let total = micros(&profile, |_| true);
    let imports = micros(&profile, |line| line.contains(";[import] slug.string "));
    let idle = micros(&profile, |line| line.starts_with("(idle) "));
    // The wait is idle time with no function above it, and the imports are
    // named, whatever the line that ran next. A tenth, not most: the calling
    // line has its own share, about as large, and a busy machine adds time the
    // thread was not running. Imports charged to that line would be none.
    assert!(idle >= 100_000, "{idle} us idle: {profile}");
    assert!(
        imports * 10 >= total - idle,
        "{imports} us importing of {total}: {profile}"
    );
}

#[test]
fn the_profile_command_writes_pprof_and_a_summary_and_leaves_the_output_alone() {
    let program = fixture_path("profile-command");
    let output_file = std::env::temp_dir().join(format!(
        "slug-cli-profile-command-{}.pprof",
        std::process::id()
    ));
    let source = busy(2_000_000);
    fs::write(&program, &source).expect("write fixture");
    let _ = fs::remove_file(&output_file);
    let plain = slug()
        .env("SLUG_NATIVE", "off")
        .arg(&program)
        .output()
        .expect("run slug");
    let profiled = slug()
        .env("SLUG_NATIVE", "off")
        .args(["profile", "--period-us", "500", "-o"])
        .arg(&output_file)
        .arg(&program)
        .output()
        .expect("run slug profile");
    fs::remove_file(&program).expect("remove fixture");
    let pprof = fs::read(&output_file).unwrap_or_default();
    let _ = fs::remove_file(&output_file);

    assert!(profiled.status.success());
    assert_eq!(profiled.stdout, plain.stdout);
    let summary = String::from_utf8(profiled.stderr).expect("stderr is UTF-8");
    assert!(summary.starts_with("profile: "), "{summary}");
    assert!(summary.contains("own time:"), "{summary}");
    // The function is named as its `val` names it.
    assert!(summary.contains(".work (line 1)"), "{summary}");
    assert!(summary.contains("wrote "), "{summary}");
    // A pprof file: its strings, among them the function's name.
    assert!(
        pprof
            .windows(b".work".len())
            .any(|window| window == b".work"),
        "{} bytes",
        pprof.len()
    );
}

#[test]
fn the_profile_command_refuses_what_it_cannot_run() {
    for (arguments, message) in [
        (vec!["profile"], "profile requires a program to run"),
        (vec!["profile", "-o"], "-o requires a file"),
        (
            vec!["profile", "--period-us", "x", "p.slug"],
            "--period-us requires a number",
        ),
        (
            vec!["profile", "https://example.test/app.clutch"],
            "profile runs a local program",
        ),
    ] {
        let output = slug().args(&arguments).output().expect("run slug profile");
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "{arguments:?}: {stderr}");
    }
}

#[test]
fn forks_are_sampled_and_marked_and_leave_the_output_alone() {
    let source = "val work = fn(n:num, acc:num):num {\n\
    if (n == 0) { acc } else { recur(n - 1, acc + n % 7) }\n\
}\n\
val main = fn() {\n\
    val a = fork { work(1500000, 0) }\n\
    val b = fork { work(1500000, 0) }\n\
    val c = fork { work(100, 0) }\n\
    select { await a }\n\
    select { await b }\n\
    select { await c }\n\
    println(\"done\")\n\
}\n";
    let program = fixture_path("profile-forks");
    fs::write(&program, source).expect("write fixture");
    let plain = slug()
        .env("SLUG_NATIVE", "off")
        .arg(&program)
        .output()
        .expect("run slug");
    fs::remove_file(&program).expect("remove fixture");
    let (output, profile) = run_profiled("forks", source, "off");

    assert!(output.status.success());
    assert_eq!(output.stdout, plain.stdout);
    let busy = micros(&profile, |line| !line.contains("(idle)"));
    let forked = micros(&profile, |line| {
        line.starts_with("[fork];") && !line.contains("(idle)")
    });
    let in_work = micros(&profile, |line| {
        line.starts_with("[fork];") && line.contains(".work:")
    });
    // What the forks did is in the profile, as theirs, and nearly all of
    // the busy time: the spawner only waited.
    assert!(forked * 10 >= busy * 8, "{forked} of {busy} us: {profile}");
    assert!(
        in_work * 10 >= forked * 8,
        "{in_work} of {forked} us: {profile}"
    );
    // The spawner's wait is idle, not a share of the busy time.
    assert!(
        micros(&profile, |line| line.starts_with("(idle)")) > 0,
        "{profile}"
    );
}

#[test]
fn imports_with_no_safe_point_between_them_are_all_in_the_profile() {
    // Nothing here calls or loops, so no sample can be taken in it: what the
    // profile has of it is what the end of the run accounts for.
    let source = "val a = import(\"slug.fmt.json\")\n\
val b = import(\"slug.fmt.toml\")\n\
val c = import(\"slug.string\")\n\
println(\"loaded\")\n";
    let program = fixture_path("profile-startup");
    let profile = profile_path("startup");
    fs::write(&program, source).expect("write fixture");
    let _ = fs::remove_file(&profile);
    let output = slug()
        .env("SLUG_PROFILE", &profile)
        .env("SLUG_PROFILE_PERIOD_US", "100")
        .arg(&program)
        .output()
        .expect("run slug");
    fs::remove_file(&program).expect("remove fixture");
    let text = fs::read_to_string(&profile).unwrap_or_default();
    let _ = fs::remove_file(&profile);

    assert!(output.status.success());
    // What is seen is what a timer request reaches: time before the first one
    // is not in the profile. Windows' timer is too coarse for this short run
    // to be sure of any, or of the first import's, so on it an empty profile
    // or one that begins at a later import is not a fault.
    if cfg!(windows) {
        return;
    }
    let imports = micros(&text, |line| line.contains("[import] "));
    let total = micros(&text, |_| true);
    assert!(imports > 0, "an empty profile: {text:?}");
    assert!(imports * 10 >= total * 8, "{imports} of {total} us: {text}");
    // Named, each of its own: not all charged to the last.
    assert!(
        text.contains("[import] slug.fmt.json") && text.contains("[import] slug.fmt.toml"),
        "{text}"
    );
}

#[cfg(unix)]
#[test]
fn a_program_that_is_killed_leaves_its_profile_and_still_dies_of_the_signal() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::ExitStatusExt;

    let source = "val work = fn(n:num, acc:num):num {\n\
    if (n == 0) { acc } else { recur(n - 1, acc + n % 7) }\n\
}\n\
println(work(200000, 0))\n\
println(\"listening\")\n\
select { after 60000 }\n";
    let program = fixture_path("profile-killed");
    let profile = profile_path("killed");
    fs::write(&program, source).expect("write fixture");
    let _ = fs::remove_file(&profile);
    let mut child = slug()
        .env("SLUG_NATIVE", "off")
        .env("SLUG_PROFILE", &profile)
        .arg(&program)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("start slug");
    // Once it is waiting, as a server is, for a while.
    let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
    while let Some(Ok(line)) = lines.next() {
        if line == "listening" {
            break;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("send the signal");
    assert!(killed.success());
    let status = child.wait().expect("wait for slug");
    fs::remove_file(&program).expect("remove fixture");
    let text = fs::read_to_string(&profile).unwrap_or_default();
    let _ = fs::remove_file(&profile);

    // It ended as the signal ends a process, as without the profile.
    assert_eq!(status.signal(), Some(15), "{status:?}");
    // And the wait is in the profile as idle time, not lost with it.
    let idle = micros(&text, |line| line.starts_with("(idle)"));
    assert!(idle >= 200_000, "{idle} us idle: {text}");
    assert!(micros(&text, |line| line.contains(".work:")) > 0, "{text}");
}

/// Runs `slug profile` on `source` and returns what it printed to standard
/// error.
fn profile_summary(kind: &str, source: &str, native: &str) -> String {
    let program = fixture_path(&format!("profile-summary-{kind}"));
    let output_file = program.with_extension("pprof");
    fs::write(&program, source).expect("write fixture");
    let output = slug()
        .env("SLUG_NATIVE", native)
        .args(["profile", "--period-us", "200", "-o"])
        .arg(&output_file)
        .arg(&program)
        .output()
        .expect("run slug profile");
    fs::remove_file(&program).expect("remove fixture");
    let _ = fs::remove_file(&output_file);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stderr).expect("stderr is UTF-8")
}

/// Windows' timer is too coarse for a short run to be sure of a sample, and
/// a profile with none says nothing of the tier.
fn too_short_to_sample(summary: &str) -> bool {
    cfg!(windows) && summary.contains(" in 0 samples")
}

#[test]
fn the_summary_names_a_hot_function_the_native_tier_left_interpreted() {
    // An `import` in a function is not compiled, so `leaky` stays interpreted
    // however hot it gets.
    let summary = profile_summary(
        "interpreted",
        "val leaky = fn(n:num, total:num):num {\n\
             val math = import(\"slug.math\")\n\
             if (n == 0) { total } else { recur(n - 1, total + n % 7) }\n\
         }\n\
         println(leaky(400000, 0))\n",
        "all",
    );
    if too_short_to_sample(&summary) {
        return;
    }
    assert!(summary.contains("native tier: "), "{summary}");
    assert!(
        summary.contains("left interpreted, by their own time:"),
        "{summary}"
    );
    let reason = summary
        .lines()
        .find(|line| line.contains(".leaky: "))
        .unwrap_or_else(|| panic!("{summary}"));
    assert!(reason.contains("is not compiled yet"), "{summary}");
    assert!(
        summary.contains(".leaky (line 1)  [interpreted]"),
        "{summary}"
    );
}

#[test]
fn the_summary_counts_the_exits_made_to_take_a_sample() {
    // Windows' timer gives a short run a sample or two, and a sample taken
    // before compiled code has run takes none out of it.
    if cfg!(windows) {
        return;
    }
    // A loaded machine can do the same anywhere, so a run that was sampled too
    // little to show it is tried again, four times as long.
    let mut iterations = 3_000_000;
    let mut summary = profile_summary("compiled", &busy(iterations), "all");
    for _ in 0..2 {
        if summary.contains(" of them to take a sample)") && summary.contains("[native tier]") {
            break;
        }
        iterations *= 4;
        summary = profile_summary("compiled", &busy(iterations), "all");
    }
    let line = summary
        .lines()
        .find(|line| line.contains("native tier: "))
        .unwrap_or_else(|| panic!("{summary}"));
    assert!(line.contains(" of them to take a sample)"), "{summary}");
    assert!(summary.contains(".work (line 1"), "{summary}");
    assert!(summary.contains("[native tier]"), "{summary}");
}

#[test]
fn without_the_native_tier_the_summary_has_no_account_of_it() {
    let summary = profile_summary("off", &busy(300_000), "off");
    assert!(!summary.contains("native tier:"), "{summary}");
    assert!(summary.contains("[interpreted]"), "{summary}");
}

/// A program whose `work` does `body`, which `run` calls 400 times. `body`
/// has a `big` of `size` to join, work with no check inside it.
fn joining(size: u32, calls: u32, tail: &str, work: &str) -> String {
    format!(
        "val {{range}} = import(\"slug.std\")\n\
val big = range({size})\n\
val named = fn(n:num, by:num = 0):num {{ n + by }}\n\
val tail = {tail}\n\
val work = {work}\n\
val run = fn(i:num, total:num):num {{\n\
    if (i == 0) {{ total }} else {{ recur(i - 1, total + work(i)) }}\n\
}}\n\
println(run({calls}, 0))\n"
    )
}

/// The share, in percent, of the profile's time under `run` whose innermost
/// function is `function`: making `big` is left out.
fn own_percent(profile: &str, function: &str) -> u64 {
    let name = format!(".{function}:");
    let own = micros(profile, |line| {
        // A stretch with no check is marked below the function that ran it.
        line.replace(";(unattributed)", "")
            .rsplit(';')
            .next()
            .is_some_and(|leaf| leaf.contains(&name))
    });
    own * 100 / micros(profile, |line| line.contains(".run:")).max(1)
}

/// The own time of `function` when `source` is profiled, checked by `holds`.
fn assert_own_percent(
    kind: &str,
    source: &str,
    native: &str,
    function: &str,
    holds: impl Fn(u64) -> bool,
) {
    let (output, profile) = run_profiled(kind, source, native);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let percent = own_percent(&profile, function);
    assert!(holds(percent), "{function} has {percent}%: {profile}");
}

const HEAVY: &str = "fn(n:num):num {\n\
    val a = big + big\n\
    val b = a + a\n\
    len(b) + n\n\
}";

#[test]
fn a_function_that_only_returns_has_its_own_time() {
    let source = joining(20000, 400, "fn(n:num):num { n }", HEAVY);
    assert_own_percent("returns", &source, "off", "work", |percent| percent > 60);
}

/// Heavy work, then a call of `tail`, which does next to nothing.
const HEAVY_THEN_CALL: &str = "fn(n:num):num {\n\
    val a = big + big\n\
    val b = a + a\n\
    tail(len(b) + n)\n\
}";

#[test]
fn a_function_about_to_run_is_not_given_its_callers_time() {
    let source = joining(20000, 400, "fn(n:num):num { n }", HEAVY_THEN_CALL);
    assert_own_percent("entering", &source, "off", "tail", |percent| percent < 30);
}

#[cfg(feature = "native")]
#[test]
fn compiled_code_is_not_given_its_interpreted_callers_time() {
    // The named argument keeps `work` interpreted, and its call comes before
    // the work, so the call of `tail` is the first thing after it.
    let work = "fn(n:num):num {\n\
    val k = named(n, by = 1)\n\
    val a = big + big\n\
    val b = a + a\n\
    tail(len(b) + k)\n\
}";
    let source = joining(1000, 8000, "fn(n:num):num { n }", work);
    assert_own_percent("into-native", &source, "all", "tail", |percent| {
        percent < 30
    });
}

#[cfg(feature = "native")]
#[test]
fn compiled_code_that_returns_keeps_its_own_time() {
    let caller = "fn(n:num):num {\n    tail(named(n, by = 1))\n}";
    let source = joining(1000, 8000, HEAVY, caller);
    assert_own_percent("out-of-native", &source, "all", "tail", |percent| {
        percent > 60
    });
}
