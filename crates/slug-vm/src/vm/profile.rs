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
//! Some work has no check inside it: a call into the host, an `import`, a wait.
//! A call that is running when a request arrives explains the sample that
//! follows, and the sample, whatever time it covers, is that call's, so a
//! slow host function shows as itself, and a wait as idle time, not as the
//! line that ran next.
//!
//! Profiles are bounded: the distinct stacks kept and the depth of each have
//! limits, with the rest folded into one overflow entry.

#[cfg(all(feature = "threads", not(target_os = "none")))]
mod timed {
    use super::{Boundary, Watch};
    use crate::sync::{Rc, Weak};
    use crate::vm::{Vm, frames::Frame, island::Inbox};
    use alloc::{boxed::Box, string::String, sync::Arc, vec::Vec};
    use core::{
        cell::{Cell, RefCell},
        sync::atomic::{AtomicBool, AtomicU64, Ordering},
        time::Duration,
    };
    use std::{
        collections::HashMap,
        sync::{Mutex, PoisonError},
        thread,
        time::Instant,
    };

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
        /// In a host function, which the stack's name gives, called from the
        /// stack's innermost function.
        Foreign,
        /// In an `import`, whose module the stack's name gives, from the
        /// stack's innermost function.
        Import,
        /// Waiting, with nothing to run: the stack is empty.
        Idle,
        /// Time that passed since the sample was requested, at no check:
        /// the stack is where the VM next looked, not where the time went.
        Unattributed,
    }

    /// A function of a profile: its module and name, and the line its code
    /// starts on. A function nothing names is `<fn #N>`, `N` its place in the
    /// module.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct ProfileFrame {
        pub module: String,
        pub function: String,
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
        /// What the state is in: an index into [`ProfileReport::names`].
        pub name: Option<u32>,
        /// Whether a fork, on a thread of its own, was running it.
        pub forked: bool,
        pub samples: u64,
        pub nanos: u64,
    }

    /// The stacks of a profile, sorted.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct ProfileReport {
        pub period: Duration,
        pub frames: Vec<ProfileFrame>,
        /// The host functions and modules the stacks' names refer to.
        pub names: Vec<String>,
        pub stacks: Vec<ProfileStack>,
        /// Samples and time beyond the limit on distinct stacks.
        pub overflow_samples: u64,
        pub overflow_nanos: u64,
        /// How many times native code left to the interpreter only to be
        /// sampled. Each exit costs the compiled function its place in its
        /// loop, so a profile with many is of a run that sampling changed.
        pub native_exits: u64,
    }

    fn report_of(data: &Data, period: Duration) -> ProfileReport {
        let mut stacks: Vec<ProfileStack> = data
            .stacks
            .iter()
            .map(|(key, totals)| ProfileStack {
                frames: key.frames.to_vec(),
                truncated: key.truncated,
                line: key.line,
                state: key.state,
                name: key.name,
                forked: key.forked,
                samples: totals.samples,
                nanos: totals.nanos,
            })
            .collect();
        sort_stacks(&mut stacks);
        ProfileReport {
            period,
            frames: data.frames.clone(),
            names: data.names.clone(),
            stacks,
            overflow_samples: data.overflow.samples,
            overflow_nanos: data.overflow.nanos,
            native_exits: data.native_exits,
        }
    }

    fn sort_stacks(stacks: &mut [ProfileStack]) {
        stacks.sort_by(|a, b| {
            (&a.frames, a.truncated, a.line, a.state, a.name, a.forked).cmp(&(
                &b.frames,
                b.truncated,
                b.line,
                b.state,
                b.name,
                b.forked,
            ))
        });
    }

    /// What tells one stack of a report from another.
    type StackKey = (Vec<u32>, bool, Option<u32>, ProfileState, Option<u32>, bool);

    impl ProfileReport {
        /// Adds what `other` found: its functions and names are matched by
        /// value, and its stacks sum with the equal ones here, up to
        /// `max_stacks`, beyond which they join the overflow.
        fn merge(&mut self, other: &ProfileReport, max_stacks: usize) {
            if self.period.is_zero() {
                self.period = other.period;
            }
            let mut frames: HashMap<ProfileFrame, u32> = self
                .frames
                .iter()
                .enumerate()
                .map(|(index, frame)| (frame.clone(), u32::try_from(index).unwrap_or(u32::MAX)))
                .collect();
            let mut names: HashMap<String, u32> = self
                .names
                .iter()
                .enumerate()
                .map(|(index, name)| (name.clone(), u32::try_from(index).unwrap_or(u32::MAX)))
                .collect();
            let frame_map: Vec<u32> = other
                .frames
                .iter()
                .map(|frame| {
                    *frames.entry(frame.clone()).or_insert_with(|| {
                        self.frames.push(frame.clone());
                        u32::try_from(self.frames.len() - 1).unwrap_or(u32::MAX)
                    })
                })
                .collect();
            let name_map: Vec<u32> = other
                .names
                .iter()
                .map(|name| {
                    *names.entry(name.clone()).or_insert_with(|| {
                        self.names.push(name.clone());
                        u32::try_from(self.names.len() - 1).unwrap_or(u32::MAX)
                    })
                })
                .collect();
            let mut at: HashMap<StackKey, usize> = self
                .stacks
                .iter()
                .enumerate()
                .map(|(index, stack)| {
                    (
                        (
                            stack.frames.clone(),
                            stack.truncated,
                            stack.line,
                            stack.state,
                            stack.name,
                            stack.forked,
                        ),
                        index,
                    )
                })
                .collect();
            for stack in &other.stacks {
                let mapped: Vec<u32> = stack
                    .frames
                    .iter()
                    .map(|&i| frame_map[i as usize])
                    .collect();
                let name = stack.name.map(|i| name_map[i as usize]);
                let key = (
                    mapped,
                    stack.truncated,
                    stack.line,
                    stack.state,
                    name,
                    stack.forked,
                );
                if let Some(&index) = at.get(&key) {
                    self.stacks[index].samples += stack.samples;
                    self.stacks[index].nanos += stack.nanos;
                } else if self.stacks.len() >= max_stacks {
                    self.overflow_samples += stack.samples;
                    self.overflow_nanos += stack.nanos;
                } else {
                    at.insert(key.clone(), self.stacks.len());
                    self.stacks.push(ProfileStack {
                        frames: key.0,
                        truncated: stack.truncated,
                        line: stack.line,
                        state: stack.state,
                        name,
                        forked: stack.forked,
                        samples: stack.samples,
                        nanos: stack.nanos,
                    });
                }
            }
            self.overflow_samples += other.overflow_samples;
            self.overflow_nanos += other.overflow_nanos;
            self.native_exits += other.native_exits;
            sort_stacks(&mut self.stacks);
        }
    }

    /// No sample is requested.
    const NONE: u64 = u64::MAX;

    /// What the timer thread and the VM share.
    struct Shared {
        /// When the oldest unserved request was made.
        requested: AtomicU64,
        stop: AtomicBool,
        /// When the wait the island is in began; `NONE` when it is in none.
        idle_since: AtomicU64,
        /// The time in waits that ended since the last sample, which a
        /// snapshot adds to a wait in progress.
        idle_total: AtomicU64,
    }

    /// What explained a stretch of the time since the last sample.
    struct Segment {
        state: ProfileState,
        name: Option<String>,
        /// The order its watch began in.
        order: u64,
        /// When it ended.
        end: u64,
    }

    /// The most segments kept between two samples: more join the last.
    const SEGMENTS: usize = 64;

    #[derive(Hash, PartialEq, Eq)]
    struct Key {
        frames: Box<[u32]>,
        truncated: bool,
        line: Option<u32>,
        state: ProfileState,
        name: Option<u32>,
        forked: bool,
    }

    /// An island a profile samples: where its requests go, and what it has
    /// sampled, which a snapshot reads from any thread.
    struct Target {
        shared: Arc<Shared>,
        inbox: Arc<Inbox>,
        data: Arc<Mutex<Data>>,
        forked: bool,
    }

    /// What a profile's islands share: one timer for all of them, the clock
    /// they read, and what the forks that have ended found.
    pub(in crate::vm) struct Registry {
        config: ProfileConfig,
        clock: ProfileClock,
        targets: Mutex<Vec<Target>>,
        /// The forks that have ended, merged as each does.
        ended: Mutex<ProfileReport>,
    }

    impl Registry {
        fn register(&self, target: Target) {
            self.targets
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(target);
        }

        fn deregister(&self, shared: &Arc<Shared>) {
            self.targets
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|target| !Arc::ptr_eq(&target.shared, shared));
        }

        /// What every island has sampled so far, running or ended, and the
        /// time each has spent since its last sample, which is waiting if it
        /// is in a wait and not accounted for otherwise. For a reader that
        /// is not one of the islands, such as one that has been signalled.
        fn snapshot(&self) -> ProfileReport {
            let now = (self.clock)();
            let period = self.config.period;
            let mut report = ProfileReport {
                period,
                ..ProfileReport::default()
            };
            let targets = self.targets.lock().unwrap_or_else(PoisonError::into_inner);
            for target in targets.iter() {
                let data = target.data.lock().unwrap_or_else(PoisonError::into_inner);
                let mut own = report_of(&data, period);
                // Since the last sample: the time in waits, which a sample
                // would have charged, and what else passed unseen.
                let tail = now.saturating_sub(data.last);
                let since = target.shared.idle_since.load(Ordering::Acquire);
                let waiting = target.shared.idle_total.load(Ordering::Acquire)
                    + if since == NONE {
                        0
                    } else {
                        now.saturating_sub(since)
                    };
                let idle = waiting.min(tail);
                let unseen = if target.shared.pending() {
                    tail - idle
                } else {
                    0
                };
                for (state, nanos) in [
                    (ProfileState::Idle, idle),
                    (ProfileState::Unattributed, unseen),
                ] {
                    if nanos > 0 {
                        own.stacks.push(ProfileStack {
                            frames: Vec::new(),
                            truncated: false,
                            line: None,
                            state,
                            name: None,
                            forked: target.forked,
                            samples: 0,
                            nanos,
                        });
                    }
                }
                report.merge(&own, self.config.max_stacks);
            }
            drop(targets);
            report.merge(
                &self.ended.lock().unwrap_or_else(PoisonError::into_inner),
                self.config.max_stacks,
            );
            report
        }

        /// Asks every island for a sample.
        fn request_all(&self) {
            let at = (self.clock)();
            for target in self
                .targets
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
            {
                target.shared.request(at);
                // Not a wake-up: an island that sleeps has nothing to
                // sample, and waking it would change what runs.
                target.inbox.raise_sample();
            }
        }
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
        frame_ids: HashMap<String, HashMap<String, HashMap<Option<u32>, u32>>>,
        names: Vec<String>,
        name_ids: HashMap<String, u32>,
        stacks: HashMap<Key, Totals>,
        overflow: Totals,
        /// Exits from native code to be sampled.
        native_exits: u64,
    }

    pub(in crate::vm) struct Profile {
        config: ProfileConfig,
        clock: ProfileClock,
        registry: Arc<Registry>,
        /// Whether this is a fork's: its stacks are marked.
        forked: bool,
        shared: Arc<Shared>,
        timer: RefCell<Option<thread::JoinHandle<()>>>,
        data: Arc<Mutex<Data>>,
        /// Whether native code left because of the request now served.
        native_exit: Cell<bool>,
        /// What ran, outside any check, since the last sample, in order,
        /// while a request waited.
        explained: RefCell<Vec<Segment>>,
        /// How many watches have begun: the order they began in.
        order: Cell<u64>,
    }

    /// The profile a VM and its tasks share, if profiling is on.
    pub(in crate::vm) type Handle = Option<Rc<Profile>>;

    thread_local! {
        /// The profile of the VM on this thread, which a wait, with no VM at
        /// hand, reports to.
        static CURRENT: RefCell<Option<Weak<Profile>>> = const { RefCell::new(None) };
    }

    fn current() -> Option<Rc<Profile>> {
        CURRENT.with(|current| current.borrow().as_ref().and_then(Weak::upgrade))
    }

    /// Before a wait: what [`Profile::watch`] says, or nothing when no
    /// profile is on.
    pub(crate) fn idle_watch() -> Option<Watch> {
        current().map(|profile| {
            profile
                .shared
                .idle_since
                .store((profile.clock)(), Ordering::Release);
            profile.watch()
        })
    }

    /// After a wait, given what [`idle_watch`] said: a request that arrived
    /// meanwhile came while idle.
    pub(crate) fn idle_done(watch: Option<Watch>) {
        let Some(watch) = watch else {
            return;
        };
        if let Some(profile) = current() {
            let since = profile.shared.idle_since.swap(NONE, Ordering::AcqRel);
            if since != NONE {
                profile
                    .shared
                    .idle_total
                    .fetch_add((profile.clock)().saturating_sub(since), Ordering::AcqRel);
            }
            if profile.arrived_during(watch) {
                profile.explain(ProfileState::Idle, watch, || None);
            }
        }
    }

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
            let (period, timer_on) = (config.period, config.timer);
            let registry = Arc::new(Registry {
                config,
                clock,
                targets: Mutex::new(Vec::new()),
                ended: Mutex::new(ProfileReport::default()),
            });
            let profile = Self::island(&registry, attention, false);
            let timer = timer_on.then(|| {
                let registry = registry.clone();
                let stop = profile.shared.clone();
                thread::spawn(move || {
                    loop {
                        thread::park_timeout(period);
                        if stop.stop.load(Ordering::Acquire) {
                            break;
                        }
                        registry.request_all();
                    }
                })
            });
            *profile.timer.borrow_mut() = timer;
            profile
        }

        /// A profile of one island, sampled with the others by the
        /// registry's timer.
        fn island(registry: &Arc<Registry>, attention: Arc<Inbox>, forked: bool) -> Self {
            let shared = Arc::new(Shared {
                requested: AtomicU64::new(NONE),
                stop: AtomicBool::new(false),
                idle_since: AtomicU64::new(NONE),
                idle_total: AtomicU64::new(0),
            });
            let clock = registry.clock.clone();
            let last = clock();
            let data = Arc::new(Mutex::new(Data {
                last,
                frames: Vec::new(),
                frame_ids: HashMap::new(),
                names: Vec::new(),
                name_ids: HashMap::new(),
                stacks: HashMap::new(),
                overflow: Totals::default(),
                native_exits: 0,
            }));
            registry.register(Target {
                shared: shared.clone(),
                inbox: attention,
                data: data.clone(),
                forked,
            });
            Self {
                config: registry.config.clone(),
                clock,
                registry: registry.clone(),
                forked,
                shared,
                timer: RefCell::new(None),
                data,
                native_exit: Cell::new(false),
                explained: RefCell::new(Vec::new()),
                order: Cell::new(0),
            }
        }

        /// A fork's island ends: what it sampled joins what the forks before
        /// it found, and it is sampled no more.
        pub(in crate::vm) fn end_fork(&self) {
            self.flush();
            self.registry.deregister(&self.shared);
            let report = self.report_own();
            self.registry
                .ended
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .merge(&report, self.config.max_stacks);
        }

        /// Stops the timer thread.
        pub(in crate::vm) fn stop(&self) {
            self.registry.deregister(&self.shared);
            self.shared.stop.store(true, Ordering::Release);
            if let Some(timer) = self.timer.borrow_mut().take() {
                timer.thread().unpark();
                let _ = timer.join();
            }
        }

        /// Whether native code ran up to the sample about to be taken.
        pub(in crate::vm) fn after_native(&self) -> bool {
            self.native_exit.get()
        }

        /// Records that native code ran up to the sample about to be taken.
        #[cfg(feature = "native-hooks")]
        pub(in crate::vm) fn ran_native(&self) {
            self.native_exit.set(true);
        }

        /// Records that native code left to the interpreter to be sampled.
        #[cfg(feature = "native-hooks")]
        pub(in crate::vm) fn note_native_exit(&self) {
            self.ran_native();
            self.data
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .native_exits += 1;
        }

        /// What this island sampled, and what the forks that have ended did.
        pub(in crate::vm) fn report(&self) -> ProfileReport {
            let mut report = self.report_own();
            report.merge(
                &self
                    .registry
                    .ended
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
                self.config.max_stacks,
            );
            report
        }

        fn report_own(&self) -> ProfileReport {
            let data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
            report_of(&data, self.config.period)
        }

        /// Before work that has no check inside it. When no request is
        /// waiting, any that arrives came during the work, and the time is
        /// not read. When one is, the work must outlast a period to have
        /// caused a request of its own, so the time is.
        pub(in crate::vm) fn watch(&self) -> Watch {
            let order = self.order.get() + 1;
            self.order.set(order);
            Watch {
                at: if self.shared.pending() {
                    (self.clock)().max(1)
                } else {
                    0
                },
                order,
            }
        }

        /// After the work: whether it ran when a request arrived.
        pub(in crate::vm) fn arrived_during(&self, watch: Watch) -> bool {
            if !self.shared.pending() {
                return false;
            }
            watch.at == 0 || {
                let period = u64::try_from(self.config.period.as_nanos()).unwrap_or(u64::MAX);
                (self.clock)().saturating_sub(watch.at) >= period
            }
        }

        /// Says what ran when the request now waiting arrived, and for how
        /// long: until now. The innermost call is the one named: what began
        /// inside this one is kept, and this one is not. What came before
        /// it, and ended before it began, is a stretch of its own.
        pub(in crate::vm) fn explain(
            &self,
            state: ProfileState,
            watch: Watch,
            name: impl FnOnce() -> Option<String>,
        ) {
            let mut explained = self.explained.borrow_mut();
            if explained
                .last()
                .is_some_and(|last| last.order > watch.order)
            {
                return;
            }
            let end = (self.clock)();
            if explained.len() >= SEGMENTS {
                // Too many to keep apart: the last takes the rest.
                if let Some(last) = explained.last_mut() {
                    last.state = state;
                    last.name = name();
                    last.order = watch.order;
                    last.end = end;
                }
                return;
            }
            explained.push(Segment {
                state,
                name: name(),
                order: watch.order,
                end,
            });
        }

        /// Takes the sample that was asked for, at a safe point where the
        /// innermost function is `stack`'s last.
        fn add(&self, stack: &[(&str, &str, Option<u32>)], truncated: bool, line: Option<u32>) {
            self.serve(stack, truncated, line, false);
        }

        /// At the end of the run, or of a fork, takes what was asked for and
        /// not served, which no safe point came for: the time since the
        /// last sample, as what explains it, or else as unattributed.
        pub(in crate::vm) fn flush(&self) {
            self.serve(&[], false, None, true);
        }

        fn serve(
            &self,
            stack: &[(&str, &str, Option<u32>)],
            truncated: bool,
            line: Option<u32>,
            end: bool,
        ) {
            let now = (self.clock)();
            let Some(requested) = self.shared.take_request() else {
                return;
            };
            let native = self.native_exit.take();
            self.shared.idle_total.store(0, Ordering::Release);
            let segments = core::mem::take(&mut *self.explained.borrow_mut());
            let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
            let period = u64::try_from(self.config.period.as_nanos()).unwrap_or(u64::MAX);
            let mut frames = Vec::with_capacity(stack.len());
            for &(module, function, start) in stack {
                frames.push(data.frame(module, function, start));
            }
            let frames: Box<[u32]> = frames.into();
            let mut counted = false;
            let mut at = data.last;
            // What ran, outside any check, in the order it ran.
            for segment in segments {
                let until = segment.end.clamp(at, now.max(at));
                let nanos = until - at;
                at = until;
                if nanos == 0 {
                    continue;
                }
                let name = segment.name.map(|name| data.name(&name));
                // Waiting has no stack: whatever resumes is not what waited.
                let (frames, truncated, line) = if segment.state == ProfileState::Idle {
                    (Box::default(), false, None)
                } else {
                    (frames.clone(), truncated, line)
                };
                self.record(
                    &mut data,
                    frames,
                    truncated,
                    line,
                    segment.state,
                    name,
                    nanos,
                    !counted,
                );
                counted = true;
            }
            // What is left ran at the safe point; at the end, it was seen by
            // no check.
            let (seen, unseen) = if end {
                (0, now.saturating_sub(at))
            } else {
                split(at, requested, now, period)
            };
            data.last = now;
            if seen > 0 {
                let state = if native {
                    ProfileState::Native
                } else {
                    ProfileState::Interpreted
                };
                self.record(
                    &mut data,
                    frames.clone(),
                    truncated,
                    line,
                    state,
                    None,
                    seen,
                    !counted,
                );
            }
            if unseen > 0 {
                // Under the stack where the VM looked, the gap shown there;
                // at the end of a run there is none.
                self.record(
                    &mut data,
                    frames,
                    truncated,
                    line,
                    ProfileState::Unattributed,
                    None,
                    unseen,
                    false,
                );
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn record(
            &self,
            data: &mut Data,
            frames: Box<[u32]>,
            truncated: bool,
            line: Option<u32>,
            state: ProfileState,
            name: Option<u32>,
            nanos: u64,
            sample: bool,
        ) {
            let key = Key {
                frames,
                truncated,
                line,
                state,
                name,
                forked: self.forked,
            };
            let at_limit = data.stacks.len() >= self.config.max_stacks;
            let totals = if at_limit && !data.stacks.contains_key(&key) {
                &mut data.overflow
            } else {
                data.stacks.entry(key).or_default()
            };
            totals.samples += u64::from(sample && state != ProfileState::Unattributed);
            totals.nanos += nanos;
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

        fn pending(&self) -> bool {
            self.requested.load(Ordering::Acquire) != NONE
        }

        fn take_request(&self) -> Option<u64> {
            match self.requested.swap(NONE, Ordering::AcqRel) {
                NONE => None,
                at => Some(at),
            }
        }
    }

    impl Data {
        fn name(&mut self, name: &str) -> u32 {
            if let Some(&id) = self.name_ids.get(name) {
                return id;
            }
            let id = u32::try_from(self.names.len()).unwrap_or(u32::MAX);
            self.names.push(name.into());
            self.name_ids.insert(name.into(), id);
            id
        }

        fn frame(&mut self, module: &str, function: &str, line: Option<u32>) -> u32 {
            if let Some(&id) = self
                .frame_ids
                .get(module)
                .and_then(|functions| functions.get(function))
                .and_then(|lines| lines.get(&line))
            {
                return id;
            }
            let id = u32::try_from(self.frames.len()).unwrap_or(u32::MAX);
            self.frames.push(ProfileFrame {
                module: module.into(),
                function: function.into(),
                line,
            });
            self.frame_ids
                .entry(module.into())
                .or_default()
                .entry(function.into())
                .or_default()
                .insert(line, id);
            id
        }
    }

    /// A reader of a running profile, which may be on any thread.
    #[derive(Clone)]
    pub struct ProfileSnapshot(Arc<Registry>);

    impl ProfileSnapshot {
        /// What has been sampled so far by every island, and the time since
        /// each last sample: in a wait, idle, and otherwise unattributed.
        #[must_use]
        pub fn report(&self) -> ProfileReport {
            self.0.snapshot()
        }
    }

    /// What a fork takes from its spawner to be sampled with it: the
    /// profile's registry, when the spawner is profiled.
    pub(in crate::vm) struct Link(Option<Arc<Registry>>);

    /// The link a fork started from `vm` takes.
    pub(in crate::vm) fn fork_link(vm: &Vm) -> Link {
        Link(vm.profile.as_ref().map(|profile| profile.registry.clone()))
    }

    /// The profile of a fork's island, which runs on the calling thread.
    pub(in crate::vm) fn fork_handle(link: &Link, inbox: &Arc<Inbox>) -> Handle {
        let registry = link.0.as_ref()?;
        let profile = Rc::new(Profile::island(registry, inbox.clone(), true));
        CURRENT.with(|current| *current.borrow_mut() = Some(Rc::downgrade(&profile)));
        Some(profile)
    }

    impl Vm {
        /// A fork's island has finished: its profile joins the spawner's.
        pub(in crate::vm) fn end_fork_profile(&mut self) {
            if let Some(profile) = self.profile.take() {
                CURRENT.with(|current| *current.borrow_mut() = None);
                profile.end_fork();
            }
        }

        /// Starts sampling Slug call stacks; [`Vm::take_profile`] returns
        /// them. Tasks the VM runs are sampled, and so are the forks it
        /// starts, which have the stacks of their own, marked `forked`.
        pub fn enable_profile(&mut self, config: ProfileConfig) {
            if let Some(old) = self.profile.take() {
                old.stop();
            }
            let profile = Rc::new(Profile::start(self.attention.clone(), config));
            CURRENT.with(|current| *current.borrow_mut() = Some(Rc::downgrade(&profile)));
            self.profile = Some(profile);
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
            CURRENT.with(|current| *current.borrow_mut() = None);
            // The time since the last safe point has none to be taken at.
            profile.flush();
            profile.stop();
            Some(profile.report())
        }

        /// A handle on the profile that another thread may read while the
        /// program runs, such as one that writes it when the process is
        /// signalled. `None` when profiling is not enabled.
        #[must_use]
        pub fn profile_snapshot(&self) -> Option<ProfileSnapshot> {
            self.profile
                .as_ref()
                .map(|profile| ProfileSnapshot(profile.registry.clone()))
        }

        /// Before a host call or an `import`; see [`Profile::watch`]. It is
        /// nothing when no profile is on.
        #[inline]
        pub(in crate::vm) fn profile_watch(&self) -> Option<Watch> {
            self.profile.as_ref().map(|profile| profile.watch())
        }

        /// After it, given what [`Vm::profile_watch`] said: a request that
        /// arrived meanwhile came while it ran, so it explains the sample.
        #[inline]
        pub(in crate::vm) fn profile_done(
            &self,
            watch: Option<Watch>,
            boundary: Boundary,
            name: impl FnOnce() -> String,
        ) {
            let Some(watch) = watch else {
                return;
            };
            if let Some(profile) = &self.profile
                && profile.arrived_during(watch)
            {
                let state = match boundary {
                    Boundary::Foreign => ProfileState::Foreign,
                    Boundary::Wait => ProfileState::Idle,
                    Boundary::Import => ProfileState::Import,
                };
                // A wait is idle time, with nothing to name.
                profile.explain(state, watch, || (state != ProfileState::Idle).then(name));
            }
        }

        /// Attributes a sample that fell due while native code ran. Code
        /// that left early left its frames to be sampled at the next safe
        /// point. Code that returned reached no check, so the sample is taken
        /// now: a later safe point would give the time to the interpreter,
        /// and to whatever it was about to run. `callee` is the function that
        /// ran, when it has no frame.
        #[cfg(feature = "native-hooks")]
        pub(in crate::vm) fn attribute_native_sample(
            &self,
            returned: bool,
            callee: Option<&crate::value::Closure>,
        ) {
            if !self.attention.sample_pending() {
                return;
            }
            let Some(profile) = &self.profile else {
                return;
            };
            if !returned {
                profile.note_native_exit();
            } else if self.attention.take_sample_request() {
                profile.ran_native();
                self.sample_profile_in(self.frames.len(), callee);
            }
        }

        /// Records the active task's stack, for the request a safe point has
        /// taken.
        #[cold]
        #[inline(never)]
        pub(in crate::vm) fn sample_profile(&self) {
            self.sample_profile_in(self.frames.len(), None);
        }

        /// [`Self::attribute_native_sample`] for a frame entered natively,
        /// which declined code did not run.
        #[cfg(feature = "native-hooks")]
        pub(in crate::vm) fn attribute_entry_outcome(&self, entry: &crate::vm::NativeEntry) {
            use crate::vm::NativeEntry;
            match entry {
                NativeEntry::Declined => {}
                NativeEntry::Exited => self.attribute_native_sample(false, None),
                NativeEntry::Returned(_) => self.attribute_native_sample(true, None),
            }
        }

        /// Before the innermost frame runs: a sample due now fell due in its
        /// caller, so it is recorded without the frame, which has done
        /// nothing yet. Not after native code, whose samples are placed by
        /// [`Self::attribute_native_sample`].
        pub(in crate::vm) fn attribute_entry_sample(&self) {
            let Some(profile) = &self.profile else {
                return;
            };
            let unstarted = self.frames.len() > 1
                && self.frames.last().is_some_and(|frame| {
                    frame.ip == 0
                        || frame
                            .program()
                            .chunk(frame.closure.chunk)
                            .is_some_and(|chunk| frame.ip == chunk.recur_entry)
                });
            if unstarted && !profile.after_native() && self.attention.take_sample_request() {
                self.sample_profile_in(self.frames.len() - 1, None);
            }
        }

        /// Records a sample due in the running frames.
        #[cold]
        #[inline(never)]
        pub(in crate::vm) fn attribute_leaving_sample(&self) {
            if self.profile.is_some() && self.attention.take_sample_request() {
                self.sample_profile();
            }
        }

        /// Records the outermost `frames` frames, with `callee` running
        /// above them.
        fn sample_profile_in(&self, frames: usize, callee: Option<&crate::value::Closure>) {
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
            let max = profile.config.max_depth.max(1);
            // `callee` takes one of the frames kept.
            let depth = max - usize::from(callee.is_some());
            let truncated = frames > depth;
            let mut stack: Vec<(&str, &str, Option<u32>)> = self.frames
                [frames.saturating_sub(depth)..frames]
                .iter()
                .map(|frame| {
                    let function = frame
                        .program()
                        .chunk(frame.closure.chunk)
                        .map_or("?", |chunk| chunk.name.as_str());
                    (frame.program().module_name(), function, line(frame, None))
                })
                .collect();
            // A function is named by the line its code starts on, and the
            // innermost one's current line is kept apart, so that the time it
            // takes itself divides by line.
            let mut current = self.frames[..frames]
                .last()
                .and_then(|frame| line(frame, frame.ip.checked_sub(1)));
            if let Some(closure) = callee
                && let Some(chunk) = closure.program.chunk(closure.chunk)
            {
                let start = chunk
                    .code
                    .iter()
                    .find_map(|instruction| instruction.span)
                    .and_then(|span| Some(closure.program.span(span)?.line));
                stack.push((closure.program.module_name(), chunk.name.as_str(), start));
                current = None;
            }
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
                idle_since: AtomicU64::new(NONE),
                idle_total: AtomicU64::new(0),
            };
            shared.request(5);
            shared.request(9);
            assert_eq!(shared.take_request(), Some(5));
            assert_eq!(shared.take_request(), None);
        }

        #[test]
        fn nested_boundaries_name_the_innermost_and_count_the_time_once() {
            let now = Arc::new(AtomicU64::new(0));
            let clock: ProfileClock = {
                let now = now.clone();
                Arc::new(move || now.load(Ordering::Relaxed))
            };
            let profile = Profile::start(
                Inbox::current(),
                ProfileConfig {
                    clock: Some(clock),
                    timer: false,
                    ..ProfileConfig::default()
                },
            );
            // A request arrives while a host call runs inside an `import`.
            profile.shared.request(5 * MS);
            let outer = profile.watch();
            let inner = profile.watch();
            now.store(40 * MS, Ordering::Relaxed);
            profile.explain(ProfileState::Foreign, inner, || Some("inner".into()));
            profile.explain(ProfileState::Import, outer, || Some("outer".into()));
            profile.add(&[("m", "f", Some(1))], false, Some(2));
            let report = profile.report();
            assert_eq!(report.stacks.len(), 1, "{report:?}");
            let stack = &report.stacks[0];
            assert_eq!(stack.state, ProfileState::Foreign);
            assert_eq!(report.names[stack.name.unwrap() as usize], "inner");
            // All of the 40 ms, once, however late the sample was.
            assert_eq!(stack.nanos, 40 * MS);
            profile.stop();
        }

        #[test]
        fn a_later_boundary_replaces_one_that_ended_before_it_began() {
            let now = Arc::new(AtomicU64::new(0));
            let clock: ProfileClock = {
                let now = now.clone();
                Arc::new(move || now.load(Ordering::Relaxed))
            };
            let profile = Profile::start(
                Inbox::current(),
                ProfileConfig {
                    clock: Some(clock),
                    timer: false,
                    ..ProfileConfig::default()
                },
            );
            // A brief call, which a request arrived in, and then a long wait:
            // the sample is taken after both, and the wait has the time.
            profile.shared.request(5 * MS);
            let call = profile.watch();
            now.store(2 * MS, Ordering::Relaxed);
            profile.explain(ProfileState::Foreign, call, || Some("brief".into()));
            let wait = profile.watch();
            now.store(120 * MS, Ordering::Relaxed);
            profile.explain(ProfileState::Idle, wait, || None);
            profile.add(&[("m", "f", Some(1))], false, Some(2));
            let report = profile.report();
            // Each has the time of its own stretch.
            let of = |state| -> u64 {
                report
                    .stacks
                    .iter()
                    .filter(|stack| stack.state == state)
                    .map(|stack| stack.nanos)
                    .sum()
            };
            assert_eq!(of(ProfileState::Foreign), 2 * MS, "{report:?}");
            assert_eq!(of(ProfileState::Idle), 118 * MS, "{report:?}");
            assert_eq!(report.stacks.len(), 2, "{report:?}");
            profile.stop();
        }

        fn report_of(
            frames: &[(&str, &str, u32)],
            stacks: Vec<(Vec<u32>, bool, u64)>,
        ) -> ProfileReport {
            ProfileReport {
                period: Duration::from_millis(1),
                frames: frames
                    .iter()
                    .map(|&(module, function, line)| ProfileFrame {
                        module: module.into(),
                        function: function.into(),
                        line: Some(line),
                    })
                    .collect(),
                names: Vec::new(),
                stacks: stacks
                    .into_iter()
                    .map(|(frames, forked, nanos)| ProfileStack {
                        frames,
                        truncated: false,
                        line: None,
                        state: ProfileState::Interpreted,
                        name: None,
                        forked,
                        samples: nanos / MS,
                        nanos,
                    })
                    .collect(),
                ..ProfileReport::default()
            }
        }

        #[test]
        fn merging_matches_functions_by_value_and_sums_equal_stacks() {
            let mut main = report_of(
                &[("m", "a", 1), ("m", "b", 2)],
                vec![(vec![0, 1], false, 4 * MS)],
            );
            // The fork numbers its functions in its own order, and runs `b`
            // under `a` as the main does, once as a fork and once not.
            let fork = report_of(
                &[("m", "b", 2), ("m", "a", 1), ("m", "c", 3)],
                vec![
                    (vec![1, 0], true, 3 * MS),
                    (vec![1, 0], true, 2 * MS),
                    (vec![1, 2], true, MS),
                ],
            );
            main.merge(&fork, 100);
            assert_eq!(main.frames.len(), 3, "{main:?}");
            let total: u64 = main.stacks.iter().map(|stack| stack.nanos).sum();
            assert_eq!(total, 10 * MS);
            // The fork's `a, b` is the main's, told apart only by being forked.
            let forked_ab: Vec<_> = main
                .stacks
                .iter()
                .filter(|stack| stack.forked && stack.frames == [0, 1])
                .collect();
            assert_eq!(forked_ab.len(), 1, "{main:?}");
            assert_eq!(forked_ab[0].nanos, 5 * MS);
            assert!(main.stacks.iter().any(|s| !s.forked && s.nanos == 4 * MS));
        }

        #[test]
        fn merging_keeps_to_the_limit_on_stacks() {
            let mut main = report_of(&[("m", "a", 1)], vec![(vec![0], false, MS)]);
            let fork = report_of(
                &[("m", "b", 2), ("m", "c", 3)],
                vec![
                    (vec![0], true, 2 * MS),
                    (vec![1], true, 3 * MS),
                    (vec![0], false, 4 * MS),
                ],
            );
            main.merge(&fork, 2);
            assert_eq!(main.stacks.len(), 2, "{main:?}");
            // A stack beyond the limit is not lost: it is the overflow.
            let kept: u64 = main.stacks.iter().map(|stack| stack.nanos).sum();
            assert_eq!(kept + main.overflow_nanos, 10 * MS);
            assert!(main.overflow_nanos > 0);
        }

        fn fake_profile(now: &Arc<AtomicU64>) -> Profile {
            let clock: ProfileClock = {
                let now = now.clone();
                Arc::new(move || now.load(Ordering::Relaxed))
            };
            Profile::start(
                Inbox::current(),
                ProfileConfig {
                    clock: Some(clock),
                    timer: false,
                    ..ProfileConfig::default()
                },
            )
        }

        #[test]
        fn the_time_after_the_last_safe_point_is_not_lost() {
            let now = Arc::new(AtomicU64::new(0));
            let profile = fake_profile(&now);
            // Imports with no safe point between them, then the run ends.
            profile.shared.request(MS);
            let first = profile.watch();
            now.store(10 * MS, Ordering::Relaxed);
            profile.explain(ProfileState::Import, first, || Some("a".into()));
            let second = profile.watch();
            now.store(30 * MS, Ordering::Relaxed);
            profile.explain(ProfileState::Import, second, || Some("b".into()));
            now.store(45 * MS, Ordering::Relaxed);
            profile.flush();
            let report = profile.report();
            let named = |name: &str| -> u64 {
                report
                    .stacks
                    .iter()
                    .filter(|stack| {
                        stack.state == ProfileState::Import
                            && stack.name.is_some_and(|n| report.names[n as usize] == name)
                    })
                    .map(|stack| stack.nanos)
                    .sum()
            };
            assert_eq!(named("a"), 10 * MS, "{report:?}");
            assert_eq!(named("b"), 20 * MS, "{report:?}");
            let unattributed: u64 = report
                .stacks
                .iter()
                .filter(|stack| stack.state == ProfileState::Unattributed)
                .map(|stack| stack.nanos)
                .sum();
            assert_eq!(unattributed, 15 * MS, "{report:?}");
            profile.stop();
        }

        #[test]
        fn a_snapshot_of_a_waiting_island_says_it_is_idle() {
            let now = Arc::new(AtomicU64::new(0));
            let profile = fake_profile(&now);
            now.store(5 * MS, Ordering::Relaxed);
            profile.shared.request(MS);
            profile.add(&[("m", "f", Some(1))], false, Some(1));
            // A wait that has begun and not ended, and a request waiting.
            profile.shared.idle_since.store(5 * MS, Ordering::Release);
            profile.shared.request(6 * MS);
            now.store(100 * MS, Ordering::Relaxed);
            let report = profile.registry.snapshot();
            let idle: u64 = report
                .stacks
                .iter()
                .filter(|stack| stack.state == ProfileState::Idle)
                .map(|stack| stack.nanos)
                .sum();
            assert_eq!(idle, 95 * MS, "{report:?}");
            assert!(
                report
                    .stacks
                    .iter()
                    .any(|stack| stack.state == ProfileState::Interpreted)
            );
            profile.stop();
        }

        #[test]
        fn a_snapshot_between_two_waits_still_counts_them() {
            let now = Arc::new(AtomicU64::new(0));
            let profile = fake_profile(&now);
            // Two waits that ended, the island in none as the snapshot is
            // taken, and a request waiting for the next safe point.
            profile
                .shared
                .idle_total
                .fetch_add(60 * MS, Ordering::AcqRel);
            profile.shared.request(MS);
            now.store(100 * MS, Ordering::Relaxed);
            let report = profile.registry.snapshot();
            let of = |state| -> u64 {
                report
                    .stacks
                    .iter()
                    .filter(|stack| stack.state == state)
                    .map(|stack| stack.nanos)
                    .sum()
            };
            assert_eq!(of(ProfileState::Idle), 60 * MS, "{report:?}");
            assert_eq!(of(ProfileState::Unattributed), 40 * MS, "{report:?}");
            profile.stop();
        }

        #[test]
        fn frames_are_interned_by_module_and_line() {
            let mut data = Data {
                last: 0,
                frames: Vec::new(),
                frame_ids: HashMap::new(),
                names: Vec::new(),
                name_ids: HashMap::new(),
                stacks: HashMap::new(),
                overflow: Totals::default(),
                native_exits: 0,
            };
            let a = data.frame("m", "f", Some(3));
            assert_eq!(data.frame("m", "f", Some(3)), a);
            assert_ne!(data.frame("m", "f", Some(4)), a);
            assert_ne!(data.frame("n", "f", Some(3)), a);
            assert_ne!(data.frame("m", "g", Some(3)), a);
            assert_eq!(data.frames.len(), 4);
        }
    }
}

#[cfg(all(feature = "threads", not(target_os = "none")))]
pub(super) use timed::{Handle, Link, fork_handle, fork_link};
#[cfg(all(feature = "threads", not(target_os = "none")))]
pub use timed::{
    ProfileClock, ProfileConfig, ProfileFrame, ProfileReport, ProfileSnapshot, ProfileStack,
    ProfileState,
};

/// The start of work that has no check inside it: when it began, if a request
/// was already waiting, and the order it began in.
#[derive(Clone, Copy)]
#[cfg_attr(
    not(all(feature = "threads", not(target_os = "none"))),
    allow(dead_code)
)]
pub(crate) struct Watch {
    at: u64,
    order: u64,
}

/// What a host boundary is: a call into the host, one declared to only
/// wait, or an `import`.
#[derive(Clone, Copy)]
pub(super) enum Boundary {
    Foreign,
    Wait,
    Import,
}

#[cfg(all(feature = "threads", not(target_os = "none")))]
pub(crate) use timed::{idle_done, idle_watch};

/// Without threads there is no timer: a profile is not available.
#[cfg(not(all(feature = "threads", not(target_os = "none"))))]
mod untimed {
    use super::{Boundary, Watch};
    use crate::vm::Vm;
    use alloc::string::String;

    #[derive(Clone, Default)]
    pub(in crate::vm) struct Handle(());

    #[cfg(not(target_os = "none"))]
    pub(crate) fn idle_watch() -> Option<Watch> {
        None
    }

    #[cfg(not(target_os = "none"))]
    pub(crate) fn idle_done(_watch: Option<Watch>) {}

    impl Vm {
        #[inline]
        #[allow(clippy::unused_self)]
        pub(in crate::vm) fn profile_watch(&self) -> Option<Watch> {
            None
        }

        #[inline]
        #[allow(clippy::unused_self)]
        pub(in crate::vm) fn profile_done(
            &self,
            _watch: Option<Watch>,
            _boundary: Boundary,
            _name: impl FnOnce() -> String,
        ) {
        }
    }
}

#[cfg(not(all(feature = "threads", not(target_os = "none"))))]
pub(super) use untimed::Handle;
#[cfg(all(not(feature = "threads"), not(target_os = "none")))]
pub(crate) use untimed::{idle_done, idle_watch};
