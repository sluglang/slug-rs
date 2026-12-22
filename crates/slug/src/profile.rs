//! What a run's profile is written as: folded stacks for flame-graph tools,
//! a pprof file for `go tool pprof` and the viewers that read it, and a short
//! summary for a person or an agent to read first.
//!
//! The VM samples; this only presents what it reported (see
//! `docs/decisions/2026-12-17-timer-sampled-profiler.md`).

use slug_vm::{ProfileReport, ProfileStack, ProfileState};
use std::collections::HashMap;
use std::fmt::Write as _;

/// One level of a call path.
struct Entry {
    /// What the level is called: `module.function`, or a host function, an
    /// import, or the reason the time has no function.
    name: String,
    /// The module, where there is one.
    file: String,
    /// The line it starts on, for a function.
    start: Option<u32>,
    /// The line it was running, for the innermost function.
    line: Option<u32>,
}

/// The path a stack is: its functions outermost first, then what the time
/// was spent in when that is not a function.
fn path(report: &ProfileReport, stack: &ProfileStack) -> Vec<Entry> {
    let mut path = Vec::with_capacity(stack.frames.len() + 2);
    if stack.forked {
        path.push(synthetic("[fork]".into()));
    }
    if stack.truncated {
        path.push(synthetic("(truncated)".into()));
    }
    for &index in &stack.frames {
        let frame = &report.frames[index as usize];
        path.push(Entry {
            name: format!("{}.{}", frame.module, frame.function),
            file: frame.module.clone(),
            start: frame.line,
            line: None,
        });
    }
    if let Some(innermost) = path.last_mut()
        && !stack.frames.is_empty()
    {
        innermost.line = stack.line;
    }
    let name = stack
        .name
        .map(|index| report.names[index as usize].as_str());
    match (stack.state, name) {
        (ProfileState::Foreign, Some(name)) => path.push(synthetic(format!("[host] {name}"))),
        (ProfileState::Import, Some(name)) => path.push(synthetic(format!("[import] {name}"))),
        (ProfileState::Idle, _) => path.push(synthetic("(idle)".into())),
        (ProfileState::Unattributed, _) => path.push(synthetic("(unattributed)".into())),
        _ => {}
    }
    path
}

fn synthetic(name: String) -> Entry {
    Entry {
        name,
        file: String::new(),
        start: None,
        line: None,
    }
}

fn state_name(state: ProfileState) -> &'static str {
    match state {
        ProfileState::Interpreted => "interpreted",
        ProfileState::Native => "native tier",
        ProfileState::Foreign => "host",
        ProfileState::Import => "import",
        ProfileState::Idle => "idle",
        ProfileState::Unattributed => "unattributed",
    }
}

/// Folded stacks, one `stack microseconds` a line: the input of flame-graph
/// tools. The innermost function carries the line it was running.
#[must_use]
pub fn folded(report: &ProfileReport) -> String {
    let mut text = String::new();
    for stack in &report.stacks {
        let names: Vec<String> = path(report, stack)
            .into_iter()
            .map(|entry| {
                let mut name = entry.name;
                if let Some(line) = entry.line.or(entry.start) {
                    let _ = write!(name, ":{line}");
                } else if !entry.file.is_empty() {
                    name.push_str(":?");
                }
                if entry.line.is_some() && stack.state == ProfileState::Native {
                    name.push_str(" [native tier]");
                }
                name
            })
            .collect();
        let _ = writeln!(text, "{} {}", names.join(";"), stack.nanos / 1000);
    }
    if report.overflow_nanos > 0 {
        let _ = writeln!(text, "(other stacks) {}", report.overflow_nanos / 1000);
    }
    text
}

/// The most functions a summary lists as left interpreted.
const TOP_INTERPRETED: usize = 5;

/// What the native tier did in a run, as a profile's summary tells it: the
/// part of the tier's own account that explains where time went.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NativeFacts {
    /// Functions that became hot, and how many of them were compiled.
    pub hot: usize,
    pub compiled: usize,
    /// Entries to compiled code from the interpreter, the activations that
    /// left it early, and the calls it could not make for want of compiled
    /// code in the callee.
    pub entries: u64,
    pub left_early: u64,
    pub uncompiled_calls: u64,
    /// Hot functions that stay interpreted.
    pub interpreted: Vec<InterpretedFunction>,
}

/// A hot function the native tier did not compile, and why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InterpretedFunction {
    pub module: String,
    pub function: String,
    pub reason: String,
}

/// A few lines for a reader who wants to know where the time went: how it
/// divides by state, and the functions it was spent in, by their own time
/// and with what they called. Time spent waiting is told apart and left out
/// of the shares: a program that waits on its forks is not slow in the
/// waiting, and every thread waits on its own clock.
#[must_use]
pub fn summary(report: &ProfileReport) -> String {
    summary_with_native(report, None)
}

/// [`summary`], and with `native`, what the native tier did: which of the
/// functions that took the time stayed interpreted, and why, and how often
/// compiled code left to the interpreter, which it also does to be sampled.
#[must_use]
#[allow(clippy::cast_precision_loss)] // Percentages and seconds to show.
pub fn summary_with_native(report: &ProfileReport, native: Option<&NativeFacts>) -> String {
    let sum = |keep: &dyn Fn(&ProfileStack) -> bool| -> u64 {
        report
            .stacks
            .iter()
            .filter(|stack| keep(stack))
            .map(|stack| stack.nanos)
            .sum()
    };
    let idle = sum(&|stack| stack.state == ProfileState::Idle);
    let forked = sum(&|stack| stack.forked && stack.state != ProfileState::Idle);
    let busy =
        sum(&|stack| stack.state != ProfileState::Idle).saturating_add(report.overflow_nanos);
    let samples: u64 = report
        .stacks
        .iter()
        .map(|stack| stack.samples)
        .sum::<u64>()
        .saturating_add(report.overflow_samples);
    let percent = |nanos: u64| {
        if busy == 0 {
            0.0
        } else {
            nanos as f64 * 100.0 / busy as f64
        }
    };
    let mut text = format!(
        "profile: {:.3}s busy, {:.3}s idle, in {samples} samples of {:?}\n",
        busy as f64 / 1e9,
        idle as f64 / 1e9,
        report.period
    );
    if busy == 0 {
        text.push_str("  nothing ran: the sampled time was all waiting, or too short to sample\n");
        return text;
    }
    // Shares are of the busy time, summed over threads: with forks it can
    // exceed the time the run took.
    if forked > 0 {
        let _ = writeln!(
            text,
            "  in forks {:.1}% of busy time, which adds the time of every thread",
            percent(forked)
        );
    }
    let mut states: Vec<(&str, u64)> = Vec::new();
    let mut own: HashMap<String, u64> = HashMap::new();
    // Own time by what ran it: compiled, then interpreted, nanoseconds.
    let mut own_states: HashMap<String, [u64; 2]> = HashMap::new();
    // Own time of each function, by its module and name.
    let mut functions: HashMap<(&str, &str), u64> = HashMap::new();
    let mut with_callees: HashMap<String, u64> = HashMap::new();
    for stack in &report.stacks {
        if stack.state == ProfileState::Idle {
            continue;
        }
        match states
            .iter_mut()
            .find(|(name, _)| *name == state_name(stack.state))
        {
            Some((_, nanos)) => *nanos += stack.nanos,
            None => states.push((state_name(stack.state), stack.nanos)),
        }
        let path = path(report, stack);
        let Some(leaf) = path.last() else {
            continue;
        };
        *own.entry(label(leaf, stack.line)).or_default() += stack.nanos;
        let ran = match stack.state {
            ProfileState::Native => Some(0),
            ProfileState::Interpreted => Some(1),
            _ => None,
        };
        if let (Some(ran), Some(&innermost)) = (ran, stack.frames.last()) {
            own_states.entry(label(leaf, stack.line)).or_default()[ran] += stack.nanos;
            let frame = &report.frames[innermost as usize];
            *functions
                .entry((frame.module.as_str(), frame.function.as_str()))
                .or_default() += stack.nanos;
        }
        // A function that calls itself is counted once per stack.
        let mut seen: Vec<&str> = Vec::new();
        for entry in &path {
            if seen.contains(&entry.name.as_str()) {
                continue;
            }
            seen.push(&entry.name);
            *with_callees.entry(label(entry, None)).or_default() += stack.nanos;
        }
    }
    if report.overflow_nanos > 0 {
        states.push(("other stacks", report.overflow_nanos));
    }
    states.sort_by_key(|state| std::cmp::Reverse(state.1));
    let shares = states
        .iter()
        .map(|(name, nanos)| format!("{name} {:.1}%", percent(*nanos)))
        .collect::<Vec<_>>();
    let _ = writeln!(text, "  {}", shares.join(", "));
    if let Some(native) = native {
        native_lines(&mut text, report, native, &functions, percent);
    }
    write_tables(&mut text, &own, &with_callees, &own_states, percent);
    text
}

/// The tables of a summary: the functions with the most own time, each with the
/// tier that ran it, and those with the most time with what they call.
fn write_tables(
    text: &mut String,
    own: &HashMap<String, u64>,
    with_callees: &HashMap<String, u64>,
    own_states: &HashMap<String, [u64; 2]>,
    percent: impl Fn(u64) -> f64,
) {
    const TOP: usize = 8;
    for (title, table) in [("own time", own), ("with what they call", with_callees)] {
        let mut rows: Vec<(&String, &u64)> = table.iter().collect();
        rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let _ = writeln!(text, "{title}:");
        for (name, nanos) in rows.into_iter().take(TOP) {
            // Which tier ran a function is part of why it took the time.
            let ran = match (title, own_states.get(name.as_str())) {
                ("own time", Some(states)) => tier_tag(*states),
                _ => String::new(),
            };
            let _ = writeln!(text, "  {:5.1}%  {name}{ran}", percent(*nanos));
        }
    }
}

/// Which tier ran a function, from its time compiled and interpreted, for the
/// end of a row.
#[allow(clippy::cast_precision_loss)] // A percentage to show.
fn tier_tag([compiled, interpreted]: [u64; 2]) -> String {
    let total = compiled + interpreted;
    if interpreted == total {
        "  [interpreted]".into()
    } else if compiled == total {
        "  [native tier]".into()
    } else {
        format!(
            "  [{:.0}% native tier]",
            compiled as f64 * 100.0 / total as f64
        )
    }
}

/// The native tier's part of a summary: how much of what got hot was
/// compiled, how often compiled code left early, and the functions with the
/// most own time that it left interpreted, with the reason.
#[allow(clippy::cast_precision_loss)] // Percentages to show.
fn native_lines(
    text: &mut String,
    report: &ProfileReport,
    native: &NativeFacts,
    functions: &HashMap<(&str, &str), u64>,
    percent: impl Fn(u64) -> f64,
) {
    if native.hot == 0 {
        text.push_str("  native tier: no function became hot\n");
        return;
    }
    let mut line = format!(
        "  native tier: {} of {} hot functions compiled; {} entries, {} left early",
        native.compiled, native.hot, native.entries, native.left_early
    );
    if report.native_exits > 0 {
        let _ = write!(line, " ({} of them to take a sample)", report.native_exits);
    }
    let _ = write!(
        line,
        ", {} calls to functions without native code",
        native.uncompiled_calls
    );
    let _ = writeln!(text, "{line}");
    let mut left: Vec<(u64, &InterpretedFunction)> = native
        .interpreted
        .iter()
        .filter_map(|function| {
            let nanos = *functions.get(&(function.module.as_str(), function.function.as_str()))?;
            (nanos > 0).then_some((nanos, function))
        })
        .collect();
    left.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.function.cmp(&b.1.function)));
    if left.is_empty() {
        return;
    }
    let _ = writeln!(text, "  left interpreted, by their own time:");
    for (nanos, function) in left.iter().take(TOP_INTERPRETED) {
        let _ = writeln!(
            text,
            "    {:5.1}%  {}.{}: {}",
            percent(*nanos),
            function.module,
            function.function,
            function.reason
        );
    }
    if left.len() > TOP_INTERPRETED {
        let _ = writeln!(text, "    and {} more", left.len() - TOP_INTERPRETED);
    }
}

/// How a level is shown in the summary: a function with the line it starts
/// on, or what it is. The innermost one also says the line it was running.
fn label(entry: &Entry, running: Option<u32>) -> String {
    match (entry.start, running) {
        (Some(start), Some(line)) if line != start => {
            format!("{} (line {start}, running line {line})", entry.name)
        }
        (Some(start), _) => format!("{} (line {start})", entry.name),
        (None, _) => entry.name.clone(),
    }
}

/// The profile as pprof's `profile.proto`, uncompressed, which `go tool
/// pprof` and the viewers that read it accept. Each stack is a sample with
/// its count and its time in nanoseconds, labelled with its state.
#[must_use]
pub fn pprof(report: &ProfileReport) -> Vec<u8> {
    let mut builder = Builder::default();
    let samples = builder.string("samples");
    let count = builder.string("count");
    let time = builder.string("time");
    let nanoseconds = builder.string("nanoseconds");
    let state_key = builder.string("state");
    let thread_key = builder.string("thread");
    let main_thread = builder.string("main");
    let fork_thread = builder.string("fork");
    let mut out = Vec::new();
    for (kind, unit) in [(samples, count), (time, nanoseconds)] {
        message(&mut out, 1, |value| {
            varint_field(value, 1, kind);
            varint_field(value, 2, unit);
        });
    }
    let mut sample_messages = Vec::new();
    for stack in &report.stacks {
        let locations: Vec<u64> = path(report, stack)
            .iter()
            .rev()
            .map(|entry| builder.location(entry))
            .collect();
        let state = builder.string(state_name(stack.state));
        let thread = if stack.forked {
            fork_thread
        } else {
            main_thread
        };
        sample_messages.push((locations, stack.samples, stack.nanos, state, thread));
    }
    if report.overflow_nanos > 0 {
        let entry = synthetic("(other stacks)".into());
        let other = builder.string("other stacks");
        sample_messages.push((
            vec![builder.location(&entry)],
            report.overflow_samples,
            report.overflow_nanos,
            other,
            main_thread,
        ));
    }
    for (locations, count, nanos, state, thread) in sample_messages {
        message(&mut out, 2, |sample| {
            packed(sample, 1, &locations);
            packed(sample, 2, &[count, nanos]);
            message(sample, 3, |label| {
                varint_field(label, 1, state_key);
                varint_field(label, 2, state);
            });
            message(sample, 3, |label| {
                varint_field(label, 1, thread_key);
                varint_field(label, 2, thread);
            });
        });
    }
    for (id, (function, line)) in builder.locations.iter().enumerate() {
        message(&mut out, 4, |location| {
            varint_field(location, 1, id as u64 + 1);
            message(location, 4, |entry| {
                varint_field(entry, 1, *function);
                varint_field(entry, 2, u64::from(*line));
            });
        });
    }
    for (id, (name, file, start)) in builder.functions.iter().enumerate() {
        message(&mut out, 5, |function| {
            varint_field(function, 1, id as u64 + 1);
            varint_field(function, 2, *name);
            varint_field(function, 3, *name);
            varint_field(function, 4, *file);
            varint_field(function, 5, u64::from(*start));
        });
    }
    for string in &builder.strings {
        bytes_field(&mut out, 6, string.as_bytes());
    }
    message(&mut out, 11, |value| {
        varint_field(value, 1, time);
        varint_field(value, 2, nanoseconds);
    });
    varint_field(
        &mut out,
        12,
        u64::try_from(report.period.as_nanos()).unwrap_or(u64::MAX),
    );
    varint_field(&mut out, 14, time);
    out
}

/// The tables a pprof file refers into.
#[derive(Default)]
struct Builder {
    strings: Vec<String>,
    string_ids: HashMap<String, u64>,
    /// `(name, file, start line)` of each function; ids count from 1.
    functions: Vec<(u64, u64, u32)>,
    function_ids: HashMap<(u64, u64, u32), u64>,
    /// `(function id, line)` of each location; ids count from 1.
    locations: Vec<(u64, u32)>,
    location_ids: HashMap<(u64, u32), u64>,
}

impl Builder {
    fn string(&mut self, text: &str) -> u64 {
        if self.strings.is_empty() {
            // Index 0 is always the empty string.
            self.strings.push(String::new());
            self.string_ids.insert(String::new(), 0);
        }
        if let Some(&id) = self.string_ids.get(text) {
            return id;
        }
        let id = self.strings.len() as u64;
        self.strings.push(text.into());
        self.string_ids.insert(text.into(), id);
        id
    }

    fn location(&mut self, entry: &Entry) -> u64 {
        let name = self.string(&entry.name);
        let file = self.string(&entry.file);
        let start = entry.start.unwrap_or(0);
        let function = *self
            .function_ids
            .entry((name, file, start))
            .or_insert_with(|| {
                self.functions.push((name, file, start));
                self.functions.len() as u64
            });
        let line = entry.line.or(entry.start).unwrap_or(0);
        *self
            .location_ids
            .entry((function, line))
            .or_insert_with(|| {
                self.locations.push((function, line));
                self.locations.len() as u64
            })
    }
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(u8::try_from(value & 0x7f).unwrap_or(0) | 0x80);
        value >>= 7;
    }
    out.push(u8::try_from(value).unwrap_or(0));
}

fn varint_field(out: &mut Vec<u8>, field: u32, value: u64) {
    push_varint(out, u64::from(field) << 3);
    push_varint(out, value);
}

fn bytes_field(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    push_varint(out, u64::from(field) << 3 | 2);
    push_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn message(out: &mut Vec<u8>, field: u32, fill: impl FnOnce(&mut Vec<u8>)) {
    let mut inner = Vec::new();
    fill(&mut inner);
    bytes_field(out, field, &inner);
}

fn packed(out: &mut Vec<u8>, field: u32, values: &[u64]) {
    let mut inner = Vec::new();
    for &value in values {
        push_varint(&mut inner, value);
    }
    bytes_field(out, field, &inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use slug_vm::ProfileFrame;
    use std::time::Duration;

    fn report() -> ProfileReport {
        let frame = |function: &str, line| ProfileFrame {
            module: "app".into(),
            function: function.into(),
            line: Some(line),
        };
        let stack = |frames: Vec<u32>, state, name, line, samples, nanos| ProfileStack {
            frames,
            truncated: false,
            line,
            state,
            name,
            forked: false,
            samples,
            nanos,
        };
        ProfileReport {
            period: Duration::from_millis(1),
            frames: vec![frame("main", 1), frame("work", 4)],
            names: vec!["slug.string.split".into()],
            stacks: vec![
                stack(
                    vec![0, 1],
                    ProfileState::Native,
                    None,
                    Some(6),
                    60,
                    60_000_000,
                ),
                stack(
                    vec![0, 1],
                    ProfileState::Foreign,
                    Some(0),
                    Some(5),
                    30,
                    30_000_000,
                ),
                stack(vec![], ProfileState::Idle, None, None, 10, 10_000_000),
            ],
            ..ProfileReport::default()
        }
    }

    /// The fields of one protobuf message: `(field, varint or bytes)`.
    fn fields(mut bytes: &[u8]) -> Vec<(u64, Result<u64, Vec<u8>>)> {
        fn read(bytes: &mut &[u8]) -> u64 {
            let mut value = 0;
            let mut shift = 0;
            loop {
                let byte = bytes[0];
                *bytes = &bytes[1..];
                value |= u64::from(byte & 0x7f) << shift;
                if byte & 0x80 == 0 {
                    return value;
                }
                shift += 7;
            }
        }
        let mut out = Vec::new();
        while !bytes.is_empty() {
            let tag = read(&mut bytes);
            if tag.trailing_zeros() >= 3 {
                out.push((tag >> 3, Ok(read(&mut bytes))));
            } else {
                let length = usize::try_from(read(&mut bytes)).unwrap();
                out.push((tag >> 3, Err(bytes[..length].to_vec())));
                bytes = &bytes[length..];
            }
        }
        out
    }

    #[test]
    fn folded_stacks_name_functions_hosts_and_idle() {
        let text = folded(&report());
        assert_eq!(
            text,
            "app.main:1;app.work:6 [native tier] 60000\n\
             app.main:1;app.work:5;[host] slug.string.split 30000\n\
             (idle) 10000\n"
        );
    }

    #[test]
    fn the_summary_says_where_the_time_went() {
        let text = summary(&report());
        // Shares are of the busy 90 ms; the waiting is told apart.
        assert!(
            text.contains("0.090s busy, 0.010s idle, in 100 samples"),
            "{text}"
        );
        assert!(text.contains("native tier 66.7%"), "{text}");
        assert!(!text.contains("idle 1"), "{text}");
        // The host call is its own, and what called it has it in its total.
        assert!(text.contains("33.3%  [host] slug.string.split"), "{text}");
        assert!(text.contains("100.0%  app.work (line 4)"), "{text}");
        assert!(
            text.contains("66.7%  app.work (line 4, running line 6)"),
            "{text}"
        );
    }

    /// The report with a fork that ran 90 ms in `work`, and waited 40 ms.
    fn with_a_fork() -> ProfileReport {
        let mut report = report();
        let fork = |frames: Vec<u32>, state, line, nanos| ProfileStack {
            frames,
            truncated: false,
            line,
            state,
            name: None,
            forked: true,
            samples: nanos / 1_000_000,
            nanos,
        };
        report.stacks.push(fork(
            vec![1],
            ProfileState::Interpreted,
            Some(5),
            90_000_000,
        ));
        report
            .stacks
            .push(fork(vec![], ProfileState::Idle, None, 40_000_000));
        report
    }

    /// Functions of an app, each with its own time and the tier that ran it.
    fn tiers() -> ProfileReport {
        let frame = |function: &str, line| ProfileFrame {
            module: "app".into(),
            function: function.into(),
            line: Some(line),
        };
        let stack = |leaf: u32, state, nanos: u64| ProfileStack {
            frames: vec![0, leaf],
            truncated: false,
            line: None,
            state,
            name: None,
            forked: false,
            samples: nanos / 1_000_000,
            nanos,
        };
        ProfileReport {
            period: Duration::from_millis(1),
            frames: vec![
                frame("main", 1),
                frame("compiled", 4),
                frame("mixed", 9),
                frame("cold", 14),
                frame("slow", 20),
                frame("unseen", 30),
            ],
            stacks: vec![
                stack(1, ProfileState::Native, 30_000_000),
                stack(2, ProfileState::Native, 15_000_000),
                stack(2, ProfileState::Interpreted, 5_000_000),
                stack(3, ProfileState::Interpreted, 40_000_000),
                stack(4, ProfileState::Interpreted, 10_000_000),
            ],
            native_exits: 12,
            ..ProfileReport::default()
        }
    }

    fn interpreted(function: &str, reason: &str) -> InterpretedFunction {
        InterpretedFunction {
            module: "app".into(),
            function: function.into(),
            reason: reason.into(),
        }
    }

    #[test]
    fn an_own_time_row_says_which_tier_ran_it() {
        let text = summary(&tiers());
        assert!(
            text.contains("app.compiled (line 4)  [native tier]"),
            "{text}"
        );
        assert!(text.contains("app.cold (line 14)  [interpreted]"), "{text}");
        // Both ran the same function: how much of it was compiled.
        assert!(
            text.contains("app.mixed (line 9)  [75% native tier]"),
            "{text}"
        );
        // What a function and its callees took is not one tier's.
        let callees = text.split("with what they call:").nth(1).expect("callees");
        assert!(!callees.contains('['), "{text}");
        // Without the tier's account there is no section for it.
        assert!(!text.contains("native tier:"), "{text}");
    }

    #[test]
    fn the_summary_names_the_hot_functions_left_interpreted_and_why() {
        let facts = NativeFacts {
            hot: 5,
            compiled: 2,
            entries: 900,
            left_early: 300,
            uncompiled_calls: 40,
            interpreted: vec![
                interpreted("slow", "instruction 3, Spawn, is not compiled yet"),
                interpreted(
                    "cold",
                    "instruction 8, CallSpreadPooled(..), is not compiled yet",
                ),
                // Hot, but never the innermost function of a sample.
                interpreted("unseen", "it has too many values"),
            ],
        };
        let text = summary_with_native(&tiers(), Some(&facts));
        assert!(
            text.contains(
                "native tier: 2 of 5 hot functions compiled; 900 entries, 300 left early \
                 (12 of them to take a sample), 40 calls to functions without native code"
            ),
            "{text}"
        );
        let listed = text
            .split("left interpreted, by their own time:")
            .nth(1)
            .and_then(|rest| rest.split("own time:").next())
            .expect("the list");
        // The most own time first, and only what the samples found running.
        let cold = listed.find("app.cold: instruction 8").expect("cold");
        let slow = listed.find("app.slow: instruction 3").expect("slow");
        assert!(cold < slow, "{listed}");
        assert!(!listed.contains("unseen"), "{listed}");
        assert!(listed.contains("40.0%"), "{listed}");
    }

    #[test]
    fn a_long_list_of_functions_left_interpreted_is_cut() {
        let mut report = tiers();
        let mut facts = NativeFacts {
            hot: 20,
            compiled: 0,
            ..NativeFacts::default()
        };
        for number in 0..7_u32 {
            report.frames.push(ProfileFrame {
                module: "app".into(),
                function: format!("f{number}"),
                line: Some(100 + number),
            });
            report.stacks.push(ProfileStack {
                frames: vec![0, 6 + number],
                truncated: false,
                line: None,
                state: ProfileState::Interpreted,
                name: None,
                forked: false,
                samples: 1,
                nanos: 1_000_000,
            });
            facts
                .interpreted
                .push(interpreted(&format!("f{number}"), "no"));
        }
        let text = summary_with_native(&report, Some(&facts));
        assert_eq!(text.matches(": no\n").count(), TOP_INTERPRETED, "{text}");
        assert!(text.contains("and 2 more"), "{text}");
    }

    #[test]
    fn a_run_in_which_nothing_got_hot_says_so() {
        let text = summary_with_native(&tiers(), Some(&NativeFacts::default()));
        assert!(
            text.contains("native tier: no function became hot"),
            "{text}"
        );
        assert!(!text.contains("left interpreted"), "{text}");
    }

    #[test]
    fn a_fork_is_marked_in_every_output() {
        let report = with_a_fork();
        let folded = folded(&report);
        assert!(folded.contains("[fork];app.work:5 90000\n"), "{folded}");
        assert!(folded.contains("[fork];(idle) 40000\n"), "{folded}");
        let summary = summary(&report);
        // 90 of the 180 busy ms, and its own waiting is not busy.
        assert!(summary.contains("0.180s busy, 0.050s idle"), "{summary}");
        assert!(summary.contains("in forks 50.0% of busy time"), "{summary}");
        assert!(summary.contains("50.0%  [fork]"), "{summary}");
        let bytes = pprof(&report);
        let strings: Vec<String> = fields(&bytes)
            .iter()
            .filter(|(field, _)| *field == 6)
            .map(|(_, value)| String::from_utf8(value.clone().unwrap_err()).unwrap())
            .collect();
        for wanted in ["thread", "main", "fork", "[fork]"] {
            assert!(strings.iter().any(|string| string == wanted), "{wanted}");
        }
    }

    #[test]
    fn a_run_that_only_waited_has_no_shares() {
        let mut report = ProfileReport::default();
        report.stacks.push(ProfileStack {
            frames: vec![],
            truncated: false,
            line: None,
            state: ProfileState::Idle,
            name: None,
            forked: false,
            samples: 5,
            nanos: 5_000_000,
        });
        let text = summary(&report);
        assert!(text.contains("nothing ran"), "{text}");
    }

    #[test]
    fn a_run_with_no_samples_says_so() {
        let text = summary(&ProfileReport::default());
        assert!(text.contains("nothing ran"), "{text}");
    }

    #[test]
    fn a_pprof_file_has_the_tables_its_samples_refer_to() {
        let bytes = pprof(&report());
        let top = fields(&bytes);
        let strings: Vec<String> = top
            .iter()
            .filter(|(field, _)| *field == 6)
            .map(|(_, value)| String::from_utf8(value.clone().unwrap_err()).unwrap())
            .collect();
        assert_eq!(strings[0], "", "index 0 is the empty string");
        for wanted in [
            "samples",
            "nanoseconds",
            "app.work",
            "[host] slug.string.split",
            "(idle)",
        ] {
            assert!(strings.iter().any(|string| string == wanted), "{wanted}");
        }
        let count = |field| top.iter().filter(|(number, _)| *number == field).count();
        assert_eq!(count(1), 2, "sample types: count and time");
        assert_eq!(count(2), 3, "one sample a stack");
        // main, work, the host function and idle, each a function and a
        // location (work twice: two lines it was running).
        assert_eq!(count(5), 4);
        assert_eq!(count(4), 5);
        // Every location a sample names is defined, leaf first.
        let locations = count(4) as u64;
        for (_, sample) in top.iter().filter(|(field, _)| *field == 2) {
            let sample = fields(sample.as_ref().unwrap_err());
            let ids = sample[0].1.as_ref().unwrap_err();
            for &id in ids {
                assert!((1..=locations).contains(&u64::from(id)), "{id}");
            }
        }
        let period = top.iter().find(|(field, _)| *field == 12).unwrap();
        assert_eq!(period.1, Ok(1_000_000));
    }
}
