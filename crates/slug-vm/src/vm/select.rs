//! `select`: building its cases, waiting on them, and running the handler
//! of the one that fires.

use super::error::RuntimeErrorKind;
use super::{Suspension, Vm, VmResult};
use crate::bytecode::{SelectCase, SelectCasesId};
#[cfg(feature = "concurrency")]
use crate::platform::Instant;
use crate::sync::Rc;
#[cfg(feature = "concurrency")]
use crate::value::Task;
use crate::value::{
    Channel, ChannelReceive, ChannelSend, SelectWake, WaitRegistration, WaitSet, Waiter,
};
use crate::{Program, Value};
#[cfg(feature = "concurrency")]
use alloc::boxed::Box;
#[cfg(feature = "concurrency")]
use alloc::string::String;
use alloc::vec::Vec;
#[cfg(feature = "concurrency")]
use core::time::Duration;

pub(super) enum RuntimeSelectCase {
    Receive {
        channel: Rc<Channel>,
        handler: Option<Value>,
    },
    Send {
        channel: Rc<Channel>,
        value: Value,
        handler: Option<Value>,
    },
    #[cfg(feature = "concurrency")]
    After {
        deadline: Instant,
        handler: Option<Value>,
    },
    #[cfg(feature = "concurrency")]
    Await {
        task: Rc<Task>,
        handler: Option<Value>,
    },
    Default {
        handler: Option<Value>,
    },
}

impl Vm {
    #[allow(clippy::too_many_lines)]
    #[cold]
    #[inline(never)]
    pub(super) fn select(&mut self, program: &Program, id: SelectCasesId) -> VmResult<()> {
        let cases = program.select_cases(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "select metadata does not exist".into(),
            )
        })?;
        #[cfg(not(feature = "concurrency"))]
        if cases
            .iter()
            .any(|case| matches!(case, SelectCase::After { .. } | SelectCase::Await { .. }))
        {
            return Err(self.runtime_capability_error("select timer or task-await"));
        }
        if cases.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidCall,
                "select requires at least one case".into(),
            ));
        }
        let mut values = Vec::with_capacity(cases.len());
        for case in cases.iter().rev() {
            let has_handler = match case {
                SelectCase::Receive { has_handler }
                | SelectCase::Send { has_handler }
                | SelectCase::After { has_handler }
                | SelectCase::Await { has_handler }
                | SelectCase::Default { has_handler } => *has_handler,
            };
            let handler = has_handler.then(|| self.pop()).transpose()?;
            let value = match case {
                SelectCase::Receive { .. } => {
                    let value = self.pop()?;
                    let Value::Channel(channel) = value else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select recv expects chan, got {}", value.type_name()),
                        ));
                    };
                    #[cfg(feature = "concurrency")]
                    if self.fork_context().is_some() {
                        channel.mark_crossed();
                    }
                    RuntimeSelectCase::Receive { channel, handler }
                }
                SelectCase::Send { .. } => {
                    let value = self.pop()?;
                    let channel = self.pop()?;
                    let Value::Channel(channel) = channel else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select send expects chan, got {}", channel.type_name()),
                        ));
                    };
                    if matches!(value, Value::Nil) {
                        return Err(
                            self.error_at(RuntimeErrorKind::Type, "send cannot send nil".into())
                        );
                    }
                    #[cfg(feature = "concurrency")]
                    if self.view.is_some() || channel.crossed() {
                        self.check_channel_send(&channel, &value)?;
                    }
                    RuntimeSelectCase::Send {
                        channel,
                        value,
                        handler,
                    }
                }
                #[cfg(feature = "concurrency")]
                SelectCase::After { .. } => {
                    let duration = self.pop()?;
                    let Value::Int(milliseconds) = duration else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select after expects num, got {}", duration.type_name()),
                        ));
                    };
                    let milliseconds = u64::try_from(milliseconds).map_err(|_| {
                        self.error_at(
                            RuntimeErrorKind::Type,
                            "select after must not be negative or too large".into(),
                        )
                    })?;
                    RuntimeSelectCase::After {
                        deadline: self
                            .progress
                            .now()
                            .checked_add(Duration::from_millis(milliseconds))
                            .ok_or_else(|| {
                                self.error_at(
                                    RuntimeErrorKind::Type,
                                    "select after is too large".into(),
                                )
                            })?,
                        handler,
                    }
                }
                #[cfg(not(feature = "concurrency"))]
                SelectCase::After { .. } => {
                    return Err(self.runtime_capability_error("select timer"));
                }
                #[cfg(feature = "concurrency")]
                SelectCase::Await { .. } => {
                    let value = self.pop()?;
                    let Value::Task(task) = value else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            format!("select await expects task, got {}", value.type_name()),
                        ));
                    };
                    if task.domain() != self.domain() {
                        return Err(self.error_at(
                            RuntimeErrorKind::Fork,
                            "this task handle is not sendable: only the task that started it, outside this fork, can await it".into(),
                        ));
                    }
                    RuntimeSelectCase::Await { task, handler }
                }
                #[cfg(not(feature = "concurrency"))]
                SelectCase::Await { .. } => {
                    return Err(self.runtime_capability_error("select task-await"));
                }
                SelectCase::Default { .. } => RuntimeSelectCase::Default { handler },
            };
            values.push(value);
        }
        values.reverse();
        let mut default = None;
        for case in &values {
            match case {
                RuntimeSelectCase::Receive { channel, handler } => {
                    self.progress.track_native_channel(channel);
                    if let ChannelReceive::Ready(value) = channel.try_receive() {
                        #[cfg(feature = "concurrency")]
                        if self.fork_context().is_some() {
                            self.check_sendable(&value, "a value received on a channel")?;
                        }
                        self.push_select_result(value, handler.clone());
                        return Ok(());
                    }
                }
                RuntimeSelectCase::Send {
                    channel,
                    value,
                    handler,
                } => {
                    self.progress.track_native_channel(channel);
                    match channel.try_send(value) {
                        ChannelSend::Ready => {
                            self.push_select_result(Value::Nil, handler.clone());
                            return Ok(());
                        }
                        ChannelSend::Closed => {
                            return Err(self.error_at(
                                RuntimeErrorKind::InvalidCall,
                                "send on a closed channel".into(),
                            ));
                        }
                        ChannelSend::Pending => {}
                    }
                }
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::Await { task, handler } => {
                    if task.is_running() {
                        return Err(self.error_at(
                            RuntimeErrorKind::InvalidCall,
                            "task cannot await itself while it is running".into(),
                        ));
                    }
                    if let Some(outcome) = task.outcome() {
                        task.observe();
                        self.push_select_result(outcome?, handler.clone());
                        return Ok(());
                    }
                }
                // A timer is never ready at once: even `after 0` parks, and
                // the scheduler wakes it on its next round, once the other
                // ready tasks and native channels have had their turn.
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { .. } => {}
                RuntimeSelectCase::Default { handler } => default = Some(handler.clone()),
            }
        }
        if let Some(handler) = default {
            self.push_select_result(Value::Nil, handler);
            return Ok(());
        }
        // Every channel of the select stays locked, in one order, from its
        // last check through its parking, so no send or receive on another
        // thread can slip between them and leave both sides waiting.
        let mut channels = values
            .iter()
            .filter_map(|case| match case {
                RuntimeSelectCase::Receive { channel, .. }
                | RuntimeSelectCase::Send { channel, .. } => Some(channel.clone()),
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { .. } | RuntimeSelectCase::Await { .. } => None,
                RuntimeSelectCase::Default { .. } => None,
            })
            .collect::<Vec<_>>();
        channels.sort_by_key(|channel| Rc::as_ptr(channel) as usize);
        channels.dedup_by(|a, b| Rc::ptr_eq(a, b));
        for channel in &channels {
            channel.drain_native();
        }
        let mut states = channels
            .iter()
            .map(|channel| channel.lock_state())
            .collect::<Vec<_>>();
        let locked = |channel: &Rc<Channel>| {
            channels
                .iter()
                .position(|candidate| Rc::ptr_eq(candidate, channel))
                .expect("every channel of the select is locked")
        };
        let mut wakes = Vec::new();
        let mut taken = None;
        for case in &values {
            match case {
                RuntimeSelectCase::Receive { channel, handler } => {
                    if let Some(value) =
                        channel.receive_locked(&mut states[locked(channel)], &mut wakes)
                    {
                        taken = Some(Some((value, handler.clone(), true)));
                        break;
                    }
                }
                RuntimeSelectCase::Send {
                    channel,
                    value,
                    handler,
                } => match channel.send_locked(&mut states[locked(channel)], value, &mut wakes) {
                    ChannelSend::Ready => {
                        taken = Some(Some((Value::Nil, handler.clone(), false)));
                        break;
                    }
                    ChannelSend::Closed => {
                        taken = Some(None);
                        break;
                    }
                    ChannelSend::Pending => {}
                },
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { .. } | RuntimeSelectCase::Await { .. } => {}
                RuntimeSelectCase::Default { .. } => {}
            }
        }
        if let Some(taken) = taken {
            drop(states);
            crate::value::run_wakes(wakes);
            let Some((value, handler, received)) = taken else {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    "send on a closed channel".into(),
                ));
            };
            #[cfg(feature = "concurrency")]
            if received && self.fork_context().is_some() {
                self.check_sendable(&value, "a value received on a channel")?;
            }
            #[cfg(not(feature = "concurrency"))]
            let _ = received;
            self.push_select_result(value, handler);
            return Ok(());
        }
        let base = self.blocking_waiter()?;
        let select_state = WaitSet::select_state(base.clone());
        let mut registrations = Vec::new();
        for case in values {
            match case {
                RuntimeSelectCase::Receive { channel, handler } => {
                    #[cfg(feature = "concurrency")]
                    let wake = if self.fork_context().is_some() {
                        SelectWake::ForkReceive {
                            handler,
                            unsendable: Box::new(
                                self.error_at(RuntimeErrorKind::Fork, String::new()),
                            ),
                        }
                    } else {
                        SelectWake::Value { handler }
                    };
                    #[cfg(not(feature = "concurrency"))]
                    let wake = SelectWake::Value { handler };
                    Channel::park_receiver(
                        &mut states[locked(&channel)],
                        Waiter::select(select_state.clone(), wake),
                    );
                    registrations.push(WaitRegistration::ChannelReceive(channel));
                }
                RuntimeSelectCase::Send {
                    channel,
                    value,
                    handler,
                } => {
                    let waiter =
                        Waiter::select(select_state.clone(), SelectWake::Value { handler });
                    waiter.set_closed_send_error(self.error_at(
                        RuntimeErrorKind::InvalidCall,
                        "send on a closed channel".into(),
                    ));
                    Channel::park_sender(&mut states[locked(&channel)], waiter, value);
                    registrations.push(WaitRegistration::ChannelSend(channel));
                }
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::Await { task, handler } => {
                    task.wait_for(Waiter::select(
                        select_state.clone(),
                        SelectWake::TaskAwait {
                            handler,
                            observer: task.observer(),
                        },
                    ));
                    registrations.push(WaitRegistration::TaskAwait(task));
                }
                #[cfg(feature = "concurrency")]
                RuntimeSelectCase::After { deadline, handler } => {
                    let timers = self.nursery.timer_service();
                    let timer = timers.borrow_mut().register(
                        deadline,
                        Waiter::select(select_state.clone(), SelectWake::Value { handler }),
                    );
                    registrations.push(WaitRegistration::Timer(
                        super::timers::TimerRegistration::new(
                            timers,
                            timer,
                            #[cfg(feature = "metrics")]
                            self.metrics.clone(),
                        ),
                    ));
                }
                RuntimeSelectCase::Default { .. } => {}
            }
        }
        drop(states);
        let registrations = WaitSet::many(
            registrations,
            #[cfg(feature = "metrics")]
            self.metrics.clone(),
        );
        WaitSet::set_select_registrations(&select_state, registrations.clone());
        self.wait_registration = Some(registrations);
        self.stack.push(Value::Nil);
        self.frames_changed();
        self.suspension = Some(Suspension::Select {
            #[cfg(feature = "concurrency")]
            span: self.owned_span(None),
        });
        Ok(())
    }

    pub(super) fn push_select_result(&mut self, value: Value, handler: Option<Value>) {
        self.stack
            .push(Value::list(vec![value, handler.unwrap_or(Value::Nil)]));
    }

    pub(super) fn select_apply(&mut self, program: &Program) -> VmResult<()> {
        let selected = self.pop()?;
        let Value::List(values) = selected else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "select result is invalid".into(),
            ));
        };
        if values.len() != 2 {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "select result has invalid arity".into(),
            ));
        }
        let value = values
            .get(0)
            .expect("select result arity was checked")
            .clone();
        let handler = values
            .get(1)
            .expect("select result arity was checked")
            .clone();
        if matches!(handler, Value::Nil) {
            self.stack.push(value);
        } else {
            self.stack.push(handler);
            self.stack.push(value);
            self.call(program, 1, None)?;
        }
        Ok(())
    }

    pub(super) fn blocking_waiter(&self) -> VmResult<Waiter> {
        self.current_waiter.clone().ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidCall,
                "blocking operations require scheduler-owned execution".into(),
            )
        })
    }
}
