//! Time-sampled Slug call stacks.
//!
//! A timer thread asks the VM for a sample by raising a bit of the flag the VM
//! already checks at calls, `recur`s, and loop back-edges, and native code
//! checks there too. The next check takes the sample: the active task's
//! frames, weighted by the time since the last one, read from a clock. The
//! instruction stream does not change, and native-tier code keeps running as
//! native code, leaving for the interpreter only to be sampled.
//!
//! A sample can only be taken at a check, so work that has none, such as a
//! host call or a wait, would be charged to whatever runs next. Each request
//! is stamped, and a sample taken more than two periods after its request is
//! split: the time up to the request goes to the stack, and the rest is
//! reported as [`ProfileState::Unattributed`], so a gap shows as a gap.
//!
//! Profiles are bounded: the distinct stacks kept and the depth of each have
//! limits, with the rest folded into one overflow entry.

#[cfg(all(feature = "threads", not(target_os = "none")))]
mod timed {
    use crate::sync::Rc;
    use crate::vm::{Vm, frames::Frame, island::Inbox};
    use alloc::{boxed::Box, string::String, sync::Arc, vec::Vec};
    use core::{
        cell::{Cell, RefCell},
        sync::atomic::{AtomicBool, AtomicU64, Ordering},
        time::Duration,
    };
    use std::{collections::HashMap, thread, time::Instant};

    /// Nanoseconds on the clock the profile reads.
    pub type ProfileClock = Arc<dyn Fn() -> u64 + Send + Sync>;

    /// What a profile samples and how much of it is kept.
    #[derive(Clone)]
    pub struct ProfileConfig {
        /// The time between sample requests.
        pub period: Duration,
        /// The clock to read, in nanoseconds; the monotonic clock by default.
        pub clock: Option<ProfileClock>,
        /// Whether a thread raises sample requests. A test turns it off to
        /// raise them itself, at times it chooses.
        pub timer: bool,
        /// The most distinct stacks kept.
        pub max_stacks: usize,
        /// The most frames kept of a stack, the innermost.
        pub max_depth: usize,
    }

    impl Default for ProfileConfig {
        fn default() -> Self {
            Self {
                period: Duration::from_millis(1),
                clock: None,
                timer: true,
                max_stacks: 4096,
                max_depth: 256,
            }
        }
    }

    /// What the VM was doing at a sample.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub enum ProfileState {
        /// Running Slug code in the interpreter.
        Interpreted,
        /// Running Slug code the native tier compiled.
        Native,
        /// Time that passed since the sample was requested, at no check:
        /// the stack is where the VM next looked, not where the time went.
        Unattributed,
    }

    /// A function of a profile: the module, and the line its code starts on.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ProfileFrame {
        pub module: String,
        pub line: Option<u32>,
    }

    /// A call stack and the time sampled in it.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ProfileStack {
        /// Indices into [`ProfileReport::frames`], outermost first.
        pub frames: Vec<u32>,
        /// Whether outer frames were left out for the depth limit.
        pub truncated: bool,
        /// The line the innermost function was running.
        pub line: Option<u32>,
        pub state: ProfileState,
        pub samples: u64,
        pub nanos: u64,
    }

    /// The stacks of a profile, sorted.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct ProfileReport {
        pub period: Duration,
        pub frames: Vec<ProfileFrame>,
        pub stacks: Vec<ProfileStack>,
        /// Samples and time beyond the limit on distinct stacks.
        pub overflow_samples: u64,
        pub overflow_nanos: u64,
    }

    /// No sample is requested.
    const NONE: u64 = u64::MAX;

    /// What the timer thread and the VM share.
    struct Shared {
        /// When the oldest unserved request was made.
        requested: AtomicU64,
        stop: AtomicBool,
    }

    #[derive(Hash, PartialEq, Eq)]
    struct Key {
        frames: Box<[u32]>,
        truncated: bool,
        line: Option<u32>,
        state: ProfileState,
    }

    #[derive(Default)]
    struct Totals {
        samples: u64,
        nanos: u64,
    }

    struct Data {
        /// The clock reading at the last sample.
        last: u64,
        frames: Vec<ProfileFrame>,
        frame_ids: HashMap<String, HashMap<Option<u32>, u32>>,
        stacks: HashMap<Key, Totals>,
        overflow: Totals,
    }

    pub(in crate::vm) struct Profile {
        config: ProfileConfig,
        clock: ProfileClock,
        shared: Arc<Shared>,
        timer: RefCell<Option<thread::JoinHandle<()>>>,
        data: RefCell<Data>,
        /// Whether native code left because of the request now served.
        native_exit: Cell<bool>,
    }

    /// The profile a VM and its tasks share, if profiling is on.
    pub(in crate::vm) type Handle = Option<Rc<Profile>>;

    /// How the time since the last sample divides: what goes to the stack the
    /// VM is in, and what passed unseen since the request.
    fn split(last: u64, requested: u64, now: u64, period: u64) -> (u64, u64) {
        let total = now.saturating_sub(last);
        let unseen = now.saturating_sub(requested.max(last));
        if unseen > period.saturating_mul(2) {
            (total - unseen, unseen)
        } else {
            (total, 0)
        }
    }

    impl Profile {
        pub(in crate::vm) fn start(attention: Arc<Inbox>, config: ProfileConfig) -> Self {
            let clock = config.clock.clone().unwrap_or_else(|| {
                let start = Instant::now();
                Arc::new(move || u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX))
            });
            let shared = Arc::new(Shared {
                requested: AtomicU64::new(NONE),
                stop: AtomicBool::new(false),
            });
            let timer = config.timer.then(|| {
                let (shared, clock, period) = (shared.clone(), clock.clone(), config.period);
                thread::spawn(move || {
                    loop {
                        thread::park_timeout(period);
                        if shared.stop.load(Ordering::Acquire) {
                            break;
                        }
                        shared.request(clock());
                        // Not a wake-up: a thread that sleeps has nothing to
                        // sample, and waking it would change what runs.
                        attention.raise_sample();
                    }
                })
            });
            let last = clock();
            Self {
                config,
                clock,
                shared,
                timer: RefCell::new(timer),
                data: RefCell::new(Data {
                    last,
                    frames: Vec::new(),
                    frame_ids: HashMap::new(),
                    stacks: HashMap::new(),
                    overflow: Totals::default(),
                }),
                native_exit: Cell::new(false),
            }
        }

        /// Stops the timer thread.
        pub(in crate::vm) fn stop(&self) {
            self.shared.stop.store(true, Ordering::Release);
            if let Some(timer) = self.timer.borrow_mut().take() {
                timer.thread().unpark();
                let _ = timer.join();
            }
        }

        /// Records that native code left to the interpreter to be sampled.
        #[cfg(feature = "native-hooks")]
        pub(in crate::vm) fn note_native_exit(&self) {
            self.native_exit.set(true);
        }

        pub(in crate::vm) fn report(&self) -> ProfileReport {
            let data = self.data.borrow();
            let mut stacks: Vec<ProfileStack> = data
                .stacks
                .iter()
                .map(|(key, totals)| ProfileStack {
                    frames: key.frames.to_vec(),
                    truncated: key.truncated,
                    line: key.line,
                    state: key.state,
                    samples: totals.samples,
                    nanos: totals.nanos,
                })
                .collect();
            stacks.sort_by(|a, b| {
                (&a.frames, a.truncated, a.line, a.state).cmp(&(
                    &b.frames,
                    b.truncated,
                    b.line,
                    b.state,
                ))
            });
            ProfileReport {
                period: self.config.period,
                frames: data.frames.clone(),
                stacks,
                overflow_samples: data.overflow.samples,
                overflow_nanos: data.overflow.nanos,
            }
        }

        fn add(&self, stack: &[(&str, Option<u32>)], truncated: bool, line: Option<u32>) {
            let now = (self.clock)();
            let Some(requested) = self.shared.take_request() else {
                return;
            };
            let native = self.native_exit.take();
            let mut data = self.data.borrow_mut();
            let (seen, unseen) = split(
                data.last,
                requested,
                now,
                u64::try_from(self.config.period.as_nanos()).unwrap_or(u64::MAX),
            );
            data.last = now;
            let state = if native {
                ProfileState::Native
            } else {
                ProfileState::Interpreted
            };
            let mut frames = Vec::with_capacity(stack.len());
            for &(module, start) in stack {
                frames.push(data.frame(module, start));
            }
            let frames: Box<[u32]> = frames.into();
            for (state, nanos) in [(state, seen), (ProfileState::Unattributed, unseen)] {
                // A sample with no time in it, or the unseen part of one that
                // was not late, is not a sample.
                if nanos == 0 && state == ProfileState::Unattributed {
                    continue;
                }
                let key = Key {
                    frames: frames.clone(),
                    truncated,
                    line,
                    state,
                };
                let at_limit = data.stacks.len() >= self.config.max_stacks;
                let totals = if at_limit && !data.stacks.contains_key(&key) {
                    &mut data.overflow
                } else {
                    data.stacks.entry(key).or_default()
                };
                totals.samples += u64::from(state != ProfileState::Unattributed);
                totals.nanos += nanos;
            }
        }
    }

    impl Drop for Profile {
        fn drop(&mut self) {
            self.stop();
        }
    }

    impl Shared {
        fn request(&self, at: u64) {
            // The oldest request stands until a sample serves it.
            let _ = self
                .requested
                .compare_exchange(NONE, at, Ordering::AcqRel, Ordering::Acquire);
        }

        fn take_request(&self) -> Option<u64> {
            match self.requested.swap(NONE, Ordering::AcqRel) {
                NONE => None,
                at => Some(at),
            }
        }
    }

    impl Data {
        fn frame(&mut self, module: &str, line: Option<u32>) -> u32 {
            if let Some(&id) = self
                .frame_ids
                .get(module)
                .and_then(|lines| lines.get(&line))
            {
                return id;
            }
            let id = u32::try_from(self.frames.len()).unwrap_or(u32::MAX);
            self.frames.push(ProfileFrame {
                module: module.into(),
                line,
            });
            self.frame_ids
                .entry(module.into())
                .or_default()
                .insert(line, id);
            id
        }
    }

    impl Vm {
        /// Starts sampling Slug call stacks; [`Vm::take_profile`] returns
        /// them. Tasks the VM runs are sampled; forks are not yet.
        pub fn enable_profile(&mut self, config: ProfileConfig) {
            if let Some(old) = self.profile.take() {
                old.stop();
            }
            self.profile = Some(Rc::new(Profile::start(self.attention.clone(), config)));
        }

        /// Asks for a sample as the timer does, at the profile's clock, for
        /// a test that drives it. The next safe point serves it.
        #[doc(hidden)]
        pub fn request_profile_sample(&self) {
            if let Some(profile) = &self.profile {
                profile.shared.request((profile.clock)());
                self.attention.raise_sample();
            }
        }

        /// Stops profiling and gives what was sampled; `None` when it was
        /// not enabled.
        #[must_use]
        pub fn take_profile(&mut self) -> Option<ProfileReport> {
            let profile = self.profile.take()?;
            profile.stop();
            Some(profile.report())
        }

        /// Records that native code left to the interpreter to be sampled.
        #[cfg(feature = "native-hooks")]
        pub(in crate::vm) fn note_native_exit(&self) {
            if let Some(profile) = &self.profile {
                profile.note_native_exit();
            }
        }

        /// Records the active task's stack, for the request a safe point has
        /// taken.
        #[cold]
        #[inline(never)]
        pub(in crate::vm) fn sample_profile(&self) {
            let Some(profile) = &self.profile else {
                return;
            };
            let line = |frame: &Frame, at: Option<usize>| -> Option<u32> {
                let chunk = frame.program().chunk(frame.closure.chunk)?;
                let instruction = match at {
                    Some(index) => chunk.code.get(index)?,
                    None => chunk
                        .code
                        .iter()
                        .find(|instruction| instruction.span.is_some())?,
                };
                Some(frame.program().span(instruction.span?)?.line)
            };
            let depth = profile.config.max_depth.max(1);
            let truncated = self.frames.len() > depth;
            let stack: Vec<(&str, Option<u32>)> = self.frames
                [self.frames.len().saturating_sub(depth)..]
                .iter()
                .map(|frame| (frame.program().module_name(), line(frame, None)))
                .collect();
            // A function is named by the line its code starts on, and the
            // innermost one's current line is kept apart, so that the time it
            // takes itself divides by line.
            let current = self
                .frames
                .last()
                .and_then(|frame| line(frame, frame.ip.checked_sub(1)));
            profile.add(&stack, truncated, current);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const MS: u64 = 1_000_000;

        #[test]
        fn a_prompt_sample_is_all_the_stack_s() {
            assert_eq!(split(10 * MS, 10 * MS, 11 * MS, MS), (MS, 0));
            // Served a little after its request: still prompt.
            assert_eq!(split(10 * MS, 11 * MS, 11 * MS + MS, MS), (2 * MS, 0));
        }

        #[test]
        fn a_late_sample_keeps_the_delay_apart() {
            // Requested at 11, served at 20: nine periods nobody looked.
            assert_eq!(split(10 * MS, 11 * MS, 20 * MS, MS), (MS, 9 * MS));
        }

        #[test]
        fn what_was_last_sampled_bounds_the_delay() {
            // A request older than the last sample cannot be unseen time
            // that the last sample already took.
            assert_eq!(split(15 * MS, 11 * MS, 16 * MS, MS), (MS, 0));
            assert_eq!(split(15 * MS, 11 * MS, 20 * MS, MS), (0, 5 * MS));
        }

        #[test]
        fn the_oldest_request_stands() {
            let shared = Shared {
                requested: AtomicU64::new(NONE),
                stop: AtomicBool::new(false),
            };
            shared.request(5);
            shared.request(9);
            assert_eq!(shared.take_request(), Some(5));
            assert_eq!(shared.take_request(), None);
        }

        #[test]
        fn frames_are_interned_by_module_and_line() {
            let mut data = Data {
                last: 0,
                frames: Vec::new(),
                frame_ids: HashMap::new(),
                stacks: HashMap::new(),
                overflow: Totals::default(),
            };
            let a = data.frame("m", Some(3));
            assert_eq!(data.frame("m", Some(3)), a);
            assert_ne!(data.frame("m", Some(4)), a);
            assert_ne!(data.frame("n", Some(3)), a);
            assert_eq!(data.frames.len(), 3);
        }
    }
}

#[cfg(all(feature = "threads", not(target_os = "none")))]
pub(super) use timed::Handle;
#[cfg(all(feature = "threads", not(target_os = "none")))]
pub use timed::{
    ProfileClock, ProfileConfig, ProfileFrame, ProfileReport, ProfileStack, ProfileState,
};

/// Without threads there is no timer: a profile is not available.
#[cfg(not(all(feature = "threads", not(target_os = "none"))))]
#[derive(Clone, Default)]
pub(super) struct Handle(());
