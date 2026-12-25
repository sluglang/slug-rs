use super::*;
use slug_vm::{ProfileConfig, ProfileState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const COUNTDOWN: &str = "val down = fn(n:num):num { if (n == 0) { 0 } else { down(n - 1) } }\n\
val main = fn() { down(20) }\n";

const MS: u64 = 1_000_000;

fn fake_clock() -> (Arc<AtomicU64>, slug_vm::ProfileClock) {
    let now = Arc::new(AtomicU64::new(0));
    let clock = {
        let now = now.clone();
        Arc::new(move || now.load(Ordering::Relaxed)) as slug_vm::ProfileClock
    };
    (now, clock)
}

fn nanos(report: &slug_vm::ProfileReport, state: ProfileState) -> u64 {
    report
        .stacks
        .iter()
        .filter(|stack| stack.state == state)
        .map(|stack| stack.nanos)
        .sum()
}

#[test]
fn a_late_sample_stays_visible_however_many_ticks_follow() {
    let program = compile("late.slug", COUNTDOWN).expect("compile");
    let (now, clock) = fake_clock();
    let mut vm = Vm::new();
    vm.enable_profile(ProfileConfig {
        period: Duration::from_millis(1),
        clock: Some(clock),
        timer: false,
        ..ProfileConfig::default()
    });
    // A request at 0 ms, and more ticks after it, none served until 50 ms.
    vm.request_profile_sample();
    now.store(10 * MS, Ordering::Relaxed);
    vm.request_profile_sample();
    now.store(50 * MS, Ordering::Relaxed);
    vm.run_program(&program).expect("run");
    let report = vm.take_profile().expect("profile");
    // The oldest request stands, so all 50 ms are reported as time nobody saw.
    assert_eq!(nanos(&report, ProfileState::Unattributed), 50 * MS);
    assert_eq!(nanos(&report, ProfileState::Interpreted), 0);
    // It is under the stack the VM was in when it looked.
    let stack = report
        .stacks
        .iter()
        .find(|stack| stack.state == ProfileState::Unattributed)
        .expect("an unattributed stack");
    assert!(!stack.frames.is_empty());
}

#[test]
fn a_prompt_sample_is_all_the_stack_s() {
    let program = compile("prompt.slug", COUNTDOWN).expect("compile");
    let (now, clock) = fake_clock();
    let mut vm = Vm::new();
    vm.enable_profile(ProfileConfig {
        period: Duration::from_millis(1),
        clock: Some(clock),
        timer: false,
        ..ProfileConfig::default()
    });
    now.store(MS, Ordering::Relaxed);
    vm.request_profile_sample();
    // Served at once, within the period: nothing was missed.
    now.store(MS + 100_000, Ordering::Relaxed);
    vm.run_program(&program).expect("run");
    let report = vm.take_profile().expect("profile");
    assert_eq!(nanos(&report, ProfileState::Unattributed), 0);
    assert_eq!(nanos(&report, ProfileState::Interpreted), MS + 100_000);
}

#[test]
fn a_profile_stays_within_its_limits() {
    let program = compile(
        "bounded.slug",
        "val leaf = fn(n:num):num {\n    n + 1\n}\n\
         val fib = fn(n:num):num {\n    if (n < 2) {\n        leaf(n)\n    } else {\n        \
         fib(n - 1) + fib(n - 2)\n    }\n}\n\
         val main = fn() { fib(27) }\n",
    )
    .expect("compile");
    let profile = |max_stacks, max_depth| {
        let mut vm = Vm::new();
        vm.enable_profile(ProfileConfig {
            period: Duration::from_micros(50),
            max_stacks,
            max_depth,
            ..ProfileConfig::default()
        });
        vm.run_program(&program).expect("run");
        vm.take_profile().expect("profile")
    };
    // The two limits are tried apart: a full stack table keeps whichever
    // stacks it saw first, which may all be shallow ones.
    let report = profile(ProfileConfig::default().max_stacks, 8);
    assert!(report.stacks.iter().all(|stack| stack.frames.len() <= 8));
    // `fib` recurses past 8, so some samples were cut short.
    assert!(report.stacks.iter().any(|stack| stack.truncated));
    // More stacks are seen than one.
    let report = profile(1, 8);
    assert!(report.stacks.len() <= 1, "{} stacks", report.stacks.len());
    assert!(report.overflow_samples > 0);
}

#[test]
fn profiling_does_not_change_the_result() {
    let program = compile("same.slug", COUNTDOWN).expect("compile");
    let plain = Vm::new().run_program(&program).expect("run");
    let mut vm = Vm::new();
    vm.enable_profile(ProfileConfig::default());
    let profiled = vm.run_program(&program).expect("run");
    assert_eq!(plain, profiled);
    assert!(vm.take_profile().is_some());
    assert!(vm.take_profile().is_none());
}

fn slow(call: &mut NativeCall<'_>) -> NativeStatus {
    std::thread::sleep(Duration::from_millis(60));
    call.return_value(NativeOwnedValue::integer(7))
}

fn profiled(
    config: ProfileConfig,
    source: &str,
    natives: Vec<slug_vm::NativeFunction>,
) -> slug_vm::ProfileReport {
    let program = compile("boundary.slug", source).expect("compile");
    let mut vm = Vm::new();
    for native in natives {
        vm.define_native(native).expect("a native is defined once");
    }
    vm.enable_profile(config);
    vm.run_program(&program).expect("run");
    vm.take_profile().expect("profile")
}

#[test]
fn a_slow_host_function_is_attributed_to_itself() {
    let module = NativeModule::new("test.slow", ()).unwrap();
    let native = module
        .function("slowly", NativeArity::Exact(0), slow)
        .unwrap();
    let report = profiled(
        ProfileConfig::default(),
        "val work = fn():num {\n    slowly() as num\n}\nwork()\n",
        vec![native],
    );
    let foreign: Vec<_> = report
        .stacks
        .iter()
        .filter(|stack| stack.state == ProfileState::Foreign)
        .collect();
    assert!(!foreign.is_empty(), "{report:#?}");
    for stack in &foreign {
        let name = stack.name.expect("a host function has a name");
        assert!(
            report.names[name as usize].ends_with("slowly"),
            "{report:#?}"
        );
    }
    // The call is nearly all of the run, and the stack it is under is the
    // function that called it.
    let spent: u64 = foreign.iter().map(|stack| stack.nanos).sum();
    let total: u64 = report.stacks.iter().map(|stack| stack.nanos).sum();
    assert!(spent * 10 >= total * 8, "{spent} of {total}: {report:#?}");
    assert!(foreign.iter().all(|stack| !stack.frames.is_empty()));
}

#[test]
fn a_wait_is_idle_and_not_charged_to_what_runs_next() {
    let report = profiled(
        ProfileConfig::default(),
        "val after_wait = fn():num {\n    1 + 1\n}\nselect { after 60 }\nafter_wait()\n",
        Vec::new(),
    );
    let idle: u64 = nanos(&report, ProfileState::Idle);
    let total: u64 = report.stacks.iter().map(|stack| stack.nanos).sum();
    assert!(idle * 10 >= total * 8, "{idle} of {total}: {report:#?}");
    // It has no stack to blame: nothing waited in a function.
    assert!(
        report
            .stacks
            .iter()
            .filter(|stack| stack.state == ProfileState::Idle)
            .all(|stack| stack.frames.is_empty())
    );
    // And what ran afterwards is not charged the wait.
    assert!(
        nanos(&report, ProfileState::Interpreted) < total / 5,
        "{report:#?}"
    );
}
