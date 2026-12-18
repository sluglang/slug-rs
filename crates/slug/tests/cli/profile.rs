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
    // Interpreted code is checked at every call and `recur`, so none of it
    // should have gone unseen.
    let unseen = micros(&profile, |line| line.contains("(unattributed)"));
    assert!(
        unseen * 10 <= total,
        "{unseen} us of {total} us unattributed: {profile}"
    );
}

#[test]
fn an_uncaught_error_still_leaves_a_profile() {
    let source = "val work = fn(n:num):num {\n\
        if (n == 0) {\n\
            throw Error {type: \"boom\", msg: \"late\"}\n\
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
    let total = micros(&profile, |_| true);
    let native = micros(&profile, |line| {
        line.split(' ')
            .rev()
            .nth(1)
            .is_some_and(|stack| stack.ends_with("[native"))
            || line.contains("[native tier]")
    });
    // Profiling would settle the loop into the interpreter if its exits for
    // samples counted against it, and then none of it would be native.
    assert!(native * 10 >= total * 8, "{native} of {total}: {profile}");
}
