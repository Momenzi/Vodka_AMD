// VODKA Continued, 2026-12-29. Adapt Native's direct calls to Normal's async registry.
//! Direct operations can return a Rust value to a matching direct result function.
//! They never expose that value to a byte-buffer request.
use super::*;
use std::any::Any;

pub(super) enum State {
    Waiting,
    Running,
    Value(Box<dyn Any + Send>),
}

pub struct Pending(Arc<Call>);

pub fn begin(block: *mut AsyncBlock) -> Result<Pending, HRESULT> {
    register(block, std::ptr::null_mut(), std::ptr::null(), Registration::Direct).map(Pending)
}

impl Pending {
    /// Cancellation and dispatch compete for the same generation. Once a write
    /// starts, cancel must not report failure while the save reaches disk.
    pub fn take(&self) -> bool {
        let mut state = lock(&self.0.state);
        if state.canceling || state.claimed.is_some() || !matches!(state.direct, Some(State::Waiting)) {
            return false;
        }
        state.direct = Some(State::Running);
        true
    }

    pub fn finish(&self, hr: HRESULT, size: usize, value: Option<Box<dyn Any + Send>>) {
        if let Some(value) = value {
            lock(&self.0.state).direct = Some(State::Value(value));
        }
        complete_call(&self.0, hr, size);
    }
}

pub fn outcome<T: 'static>(block: *mut AsyncBlock, capacity: usize) -> Result<T, HRESULT> {
    if block.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut calls = lock(&CALLS);
    let hr = status(block);
    if hr < 0 {
        return Err(hr);
    }
    let call = calls.get(&(block as usize)).ok_or(E_ILLEGAL_METHOD_CALL)?;
    let mut state = lock(&call.state);
    if !matches!(&state.direct, Some(State::Value(value)) if value.is::<T>()) {
        return Err(E_INVALIDARG);
    }
    // A size read earlier can belong to a previous use of this block.
    // Check the typed value and this call's actual size before consuming it.
    if state.claimed.is_some_and(|(_, size)| capacity < size) {
        return Err(E_NOT_SUFFICIENT_BUFFER);
    }
    let Some(State::Value(value)) = state.direct.take() else {
        unreachable!()
    };
    drop(state);
    calls.remove(&(block as usize));
    value.downcast().map(|value| *value).map_err(|_| E_INVALIDARG)
}

pub fn run(block: *mut AsyncBlock, work: impl FnOnce(*mut AsyncBlock) -> HRESULT + Send + 'static) -> HRESULT {
    let pending = match register(block, std::ptr::null_mut(), std::ptr::null(), Registration::DirectRun) {
        Ok(call) => Pending(call),
        Err(hr) => return hr,
    };
    let queue = lock(&pending.0.state).queue.clone();
    let worker = Pending(Arc::clone(&pending.0));
    let task = Task {
        context: 0,
        callback: TaskCallback::Direct(Box::new(move |canceled| {
            if worker.take() {
                let hr = if canceled {
                    E_ABORT
                } else {
                    let call = worker.0.as_ref();
                    let accounting = lock(&call.state).queue.as_ref().map_or(std::ptr::null(), |q| Arc::as_ptr(&q.accounting));
                    in_callback(accounting, call, || work(call.block.0.get()))
                };
                let hr = if hr == E_PENDING { E_ABORT } else { hr.min(S_OK) };
                worker.finish(hr, 0, None);
            }
        })),
    };
    if queue.is_none_or(|q| q.submit(WORK, 0, task) != S_OK) && pending.take() {
        pending.finish(E_ABORT, 0, None);
    }
    S_OK
}

pub fn end_queue(
    queue: *const Queue,
    wait: bool,
    context: *mut c_void,
    then: Option<TerminatedCallback>,
) -> HRESULT {
    terminate(queue, wait, context, then, true)
}
