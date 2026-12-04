//! Event consumers for the mobile SDKs. Pull bridges keep managed callbacks on
//! their SDK thread. The C callback bridge owns a dedicated dispatch thread.
use std::{
    ffi::{CString, c_char, c_void},
    ptr,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::oneshot;

use crate::events::{Event, subscribe_mobile_events};

static REGISTERED: AtomicBool = AtomicBool::new(false);
const DUPLICATE: &str = "an event listener is already registered or clearing";

type Callback = extern "C" fn(*const c_char, *mut c_void);
type Cleared = extern "C" fn(*mut c_void);

// These are opaque caller-owned pointers. Only the caller's callback interprets
// them. Keeping their address as an integer lets the worker move the context.
struct Completion {
    callback: Cleared,
    context: usize,
}

enum State {
    Idle,
    Active(oneshot::Sender<()>),
    Clearing(Vec<Completion>),
}

static CALLBACK: Mutex<State> = Mutex::new(State::Idle);

fn claim_listener() -> bool {
    REGISTERED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

fn release_listener() {
    REGISTERED.store(false, Ordering::Release);
}

fn string(value: &str) -> CString {
    CString::new(value).expect("event string contains no NUL")
}

fn event_json(event: &Event) -> CString {
    string(&serde_json::to_string(event).expect("event can be serialized"))
}

#[unsafe(no_mangle)]
extern "C" fn rpc_set_metrics_interval_ms(interval_ms: u32) -> *mut c_char {
    match interval_ms {
        500 | 1000 => {
            crate::events::MOBILE.set_fast_metrics(interval_ms == 500);
            ptr::null_mut()
        }
        _ => string("metrics interval must be 500 or 1000 ms").into_raw(),
    }
}

#[cfg(test)]
#[test]
fn embedded_metrics_interval_accepts_only_documented_values() {
    assert!(rpc_set_metrics_interval_ms(500).is_null());
    assert_eq!(crate::events::MOBILE.interval().as_millis(), 500);
    let invalid = rpc_set_metrics_interval_ms(750);
    assert!(!invalid.is_null());
    drop(unsafe { CString::from_raw(invalid) });
    assert_eq!(crate::events::MOBILE.interval().as_millis(), 500);
    assert!(rpc_set_metrics_interval_ms(1000).is_null());
    assert_eq!(crate::events::MOBILE.interval().as_millis(), 1000);
}

#[unsafe(no_mangle)]
extern "C" fn rpc_set_event_callback(
    callback: Option<Callback>,
    context: *mut c_void,
) -> *mut c_char {
    let Some(callback) = callback else {
        return string("an event callback is required").into_raw();
    };
    let mut state = CALLBACK.lock().unwrap();
    if !claim_listener() {
        return string(DUPLICATE).into_raw();
    }
    let mut events = subscribe_mobile_events();
    let (send_stop, mut stop) = oneshot::channel();
    let context = context as usize;
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    let thread = runtime.and_then(|runtime| {
        std::thread::Builder::new()
            .name("rsproxycache-events".into())
            .spawn(move || {
                while let Some(value) = runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = &mut stop => None,
                        event = events.recv() => event.ok().as_ref().map(event_json),
                    }
                }) {
                    // Claim the callback without holding a lock or entering
                    // Tokio while running host code. The host may clear, start
                    // or close the proxy from the callback.
                    if !matches!(*CALLBACK.lock().unwrap(), State::Active(_)) {
                        break;
                    }
                    callback(value.as_ptr(), context as *mut c_void);
                }
                drop(events);
                let completions = {
                    let mut state = CALLBACK.lock().unwrap();
                    let previous = std::mem::replace(&mut *state, State::Idle);
                    release_listener();
                    match previous {
                        State::Clearing(completions) => completions,
                        _ => Vec::new(),
                    }
                };
                for completion in completions {
                    (completion.callback)(completion.context as *mut c_void);
                }
            })
    });
    match thread {
        Ok(_) => {
            *state = State::Active(send_stop);
            ptr::null_mut()
        }
        Err(_) => {
            release_listener();
            string("could not start the event dispatcher").into_raw()
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn rpc_clear_event_callback(on_cleared: Option<Cleared>, context: *mut c_void) {
    let completion = on_cleared.map(|callback| Completion {
        callback,
        context: context as usize,
    });
    let mut state = CALLBACK.lock().unwrap();
    match &mut *state {
        State::Idle => {
            drop(state);
            if let Some(callback) = on_cleared {
                callback(context);
            }
        }
        State::Clearing(completions) => completions.extend(completion),
        State::Active(_) => {
            let prior = std::mem::replace(
                &mut *state,
                State::Clearing(completion.into_iter().collect()),
            );
            if let State::Active(stop) = prior {
                let _ = stop.send(());
            }
        }
    }
}

#[cfg(any(test, target_os = "android", target_env = "ohos"))]
mod pull {
    use super::*;
    use crate::events::EventReceiver;

    #[unsafe(no_mangle)]
    extern "C" fn rpc_open_event_reader() -> *mut c_void {
        if !claim_listener() {
            return ptr::null_mut();
        }
        Box::into_raw(Box::new(subscribe_mobile_events())).cast()
    }

    #[cfg(any(test, target_env = "ohos"))]
    #[unsafe(no_mangle)]
    extern "C" fn rpc_event_reader_can_clear(reader: *const c_void) -> bool {
        !reader.is_null() || !REGISTERED.load(Ordering::Acquire)
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn rpc_poll_event_reader(reader: *mut c_void) -> *mut c_char {
        let reader = unsafe { &mut *reader.cast::<EventReceiver>() };
        match reader.try_recv() {
            Ok(event) => event_json(&event).into_raw(),
            Err(_) => ptr::null_mut(),
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn rpc_close_event_reader(reader: *mut c_void) {
        drop(unsafe { Box::from_raw(reader.cast::<EventReceiver>()) });
        release_listener();
    }

    #[cfg(test)]
    #[test]
    fn event_reader_releases_registration_on_close() {
        unsafe {
            assert!(rpc_event_reader_can_clear(ptr::null()));
            let live_reader = rpc_open_event_reader();
            assert!(!live_reader.is_null());
            assert!(rpc_event_reader_can_clear(live_reader));
            assert!(!rpc_event_reader_can_clear(ptr::null()));
            assert!(rpc_open_event_reader().is_null());
            rpc_close_event_reader(live_reader);
            assert!(rpc_event_reader_can_clear(ptr::null()));
            let replacement = rpc_open_event_reader();
            assert!(!replacement.is_null());
            rpc_close_event_reader(replacement);
        }
    }
}
