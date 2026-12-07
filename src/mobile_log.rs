//! Host log bridge for mobile SDKs. Captures `tracing` records on a bounded
//! non-blocking queue and delivers versioned JSON to a single C callback
//! thread or a pull reader (Android / HarmonyOS).
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::{CStr, CString, c_char, c_void},
    fmt::Write as _,
    ptr,
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use tracing::{
    Dispatch, Event as TracingEvent, Level, Subscriber,
    dispatcher::{DefaultGuard, set_default},
    field::{Field, Visit},
    span::{Attributes, Id, Record},
};

use tracing_subscriber::{
    Layer,
    layer::{Context, SubscriberExt},
    registry::LookupSpan,
};

const QUEUE_CAPACITY: usize = 512;
const RATE_BUCKET_CAPACITY: usize = 256;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(5);
const DUPLICATE: &str = "a log listener is already registered or clearing";

static REGISTERED: AtomicBool = AtomicBool::new(false);
static DISPATCH: LazyLock<Dispatch> = LazyLock::new(|| {
    let subscriber = tracing_subscriber::registry().with(MobileLogLayer);
    #[cfg(target_env = "ohos")]
    let subscriber = subscriber.with(crate::ohos_log::layer());
    Dispatch::new(subscriber)
});

thread_local! {
    static RUNTIME_DISPATCH: RefCell<Option<DefaultGuard>> = const { RefCell::new(None) };
}

pub(crate) fn enter() -> DefaultGuard {
    set_default(&DISPATCH)
}

pub(crate) fn enter_runtime_thread() {
    RUNTIME_DISPATCH.set(Some(enter()));
}

pub(crate) fn leave_runtime_thread() {
    RUNTIME_DISPATCH.replace(None);
}

type LogCallback = extern "C" fn(*const c_char, *mut c_void);
type LogCleared = extern "C" fn(*mut c_void);

struct Completion {
    callback: LogCleared,
    context: usize,
}

enum State {
    Idle,
    Active(Arc<LogQueue>),
    Clearing(Vec<Completion>),
}

static CALLBACK: Mutex<State> = Mutex::new(State::Idle);
static ACTIVE_QUEUE: Mutex<Option<Arc<LogQueue>>> = Mutex::new(None);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogEntry {
    version: u8,
    timestamp_ms: u64,
    level: &'static str,
    tag: String,
    code: String,
    message: String,
    request_id: Option<String>,
    source_url: Option<String>,
    url: Option<String>,
    host: Option<String>,
    error_code: Option<String>,
}

impl LogEntry {
    fn is_high_priority(&self) -> bool {
        matches!(self.level, "ERROR" | "WARN")
    }
}

struct QueueInner {
    items: VecDeque<LogEntry>,
    rate_limiter: RateLimiter,
    closed: bool,
    dropped_low: u64,
    dropped_high: u64,
}

struct LogQueue {
    max_level: u8,
    inner: Mutex<QueueInner>,
    ready: Condvar,
}

impl LogQueue {
    fn new(max_level: u8) -> Self {
        Self {
            max_level,
            inner: Mutex::new(QueueInner {
                items: VecDeque::with_capacity(64),
                rate_limiter: RateLimiter::default(),
                closed: false,
                dropped_low: 0,
                dropped_high: 0,
            }),
            ready: Condvar::new(),
        }
    }

    fn push(&self, mut entry: LogEntry) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.closed || !inner.rate_limiter.check(&mut entry) {
            return;
        }
        if inner.items.len() >= QUEUE_CAPACITY {
            if !entry.is_high_priority() {
                inner.dropped_low += 1;
                return;
            }
            if let Some(pos) = inner.items.iter().position(|item| !item.is_high_priority()) {
                inner.items.remove(pos);
                inner.dropped_low += 1;
            } else {
                inner.dropped_high += 1;
                return;
            }
        }
        inner.items.push_back(entry);
        self.ready.notify_one();
    }

    fn pop_blocking(&self) -> Option<LogEntry> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if inner.closed {
                return None;
            }
            if let Some(entry) = inner.items.pop_front() {
                return Some(attach_dropped_note(entry, &mut inner));
            }
            inner = self.ready.wait(inner).unwrap_or_else(|p| p.into_inner());
        }
    }

    #[cfg(any(test, target_env = "ohos"))]
    fn try_pop(&self) -> Option<LogEntry> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.closed {
            return None;
        }
        inner
            .items
            .pop_front()
            .map(|entry| attach_dropped_note(entry, &mut inner))
    }

    #[cfg(any(test, target_os = "android"))]
    fn try_pop_for_delivery(&self) -> Option<(LogEntry, (u64, u64))> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.closed {
            return None;
        }
        let entry = inner.items.pop_front()?;
        let dropped = (inner.dropped_low, inner.dropped_high);
        Some((attach_dropped_counts(entry, dropped), dropped))
    }

    #[cfg(any(test, target_os = "android"))]
    fn commit_dropped(&self, (low, high): (u64, u64)) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        // Logs can overflow the queue while the selected message is being delivered.
        inner.dropped_low -= low;
        inner.dropped_high -= high;
    }

    fn close_and_clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.closed = true;
        inner.items.clear();
        self.ready.notify_all();
    }
}

fn attach_dropped_note(entry: LogEntry, inner: &mut QueueInner) -> LogEntry {
    let low = std::mem::take(&mut inner.dropped_low);
    let high = std::mem::take(&mut inner.dropped_high);
    attach_dropped_counts(entry, (low, high))
}

fn attach_dropped_counts(mut entry: LogEntry, (low, high): (u64, u64)) -> LogEntry {
    if low != 0 || high != 0 {
        let _ = write!(entry.message, " (dropped_logs: low={low}, high={high})");
    }
    entry
}

#[derive(Hash, PartialEq, Eq)]
struct RateKey {
    level: &'static str,
    code: String,
    host: Option<String>,
    message: String,
}

struct RateBucket {
    window_start: Instant,
    suppressed: u64,
}

#[derive(Default)]
struct RateLimiter {
    buckets: HashMap<RateKey, RateBucket>,
    next_prune: Option<Instant>,
}

impl RateLimiter {
    fn check(&mut self, entry: &mut LogEntry) -> bool {
        if !entry.is_high_priority() {
            return true;
        }
        let now = Instant::now();
        if self.buckets.len() == RATE_BUCKET_CAPACITY
            && self.next_prune.is_none_or(|deadline| now >= deadline)
        {
            self.buckets
                .retain(|_, bucket| now.duration_since(bucket.window_start) < RATE_LIMIT_WINDOW);
            self.next_prune = Some(now + RATE_LIMIT_WINDOW);
        }
        let can_insert = self.buckets.len() < RATE_BUCKET_CAPACITY;
        let key = RateKey {
            level: entry.level,
            code: entry.code.clone(),
            host: entry.host.clone(),
            message: entry.message.clone(),
        };
        match self.buckets.get_mut(&key) {
            Some(bucket) if now.duration_since(bucket.window_start) < RATE_LIMIT_WINDOW => {
                bucket.suppressed += 1;
                false
            }
            Some(bucket) => {
                let suppressed = bucket.suppressed;
                bucket.window_start = now;
                bucket.suppressed = 0;
                if suppressed > 0 {
                    let _ = write!(entry.message, " (suppressed {suppressed} similar)");
                }
                true
            }
            None if can_insert => {
                self.buckets.insert(
                    key,
                    RateBucket {
                        window_start: now,
                        suppressed: 0,
                    },
                );
                true
            }
            // Let unmatched warnings reach the bounded queue without allocating new buckets.
            None => true,
        }
    }
}

struct RequestId(String);

#[cfg(test)]
#[test]
fn warning_rate_buckets_stay_bounded() {
    let mut limiter = RateLimiter::default();
    for index in 0..3_000 {
        let mut log = LogEntry {
            version: 1,
            timestamp_ms: 0,
            level: "WARN",
            tag: "test".into(),
            code: "warning".into(),
            message: format!("distinct diagnostic {index}"),
            request_id: None,
            source_url: None,
            url: None,
            host: None,
            error_code: None,
        };
        assert!(limiter.check(&mut log));
    }
    assert_eq!(limiter.buckets.len(), 256);
}

#[derive(Default)]
struct FieldCollector {
    message: Option<String>,
    code: Option<String>,
    request_id: Option<String>,
    source_url: Option<String>,
    url: Option<String>,
    host: Option<String>,
    error_code: Option<String>,
    extras: String,
}

impl FieldCollector {
    fn push_extra(&mut self, name: &str, value: &str) {
        if !self.extras.is_empty() {
            self.extras.push_str(", ");
        }
        let _ = write!(self.extras, "{name}={value}");
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message = Some(value.to_owned()),
            "code" => self.code = Some(value.to_owned()),
            "request_id" | "requestId" => self.request_id = Some(value.to_owned()),
            "source_url" | "sourceUrl" => self.source_url = Some(value.to_owned()),
            "url" => self.url = Some(value.to_owned()),
            "host" | "targetHost" => self.host = Some(value.to_owned()),
            "error_code" | "errorCode" => self.error_code = Some(value.to_owned()),
            name => self.push_extra(name, value),
        }
    }
}

impl Visit for FieldCollector {
    fn record_str(&mut self, field: &Field, value: &str) {
        FieldCollector::record_str(self, field, value);
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if matches!(field.name(), "request_id" | "requestId") {
            self.request_id = Some(value.to_string());
        } else {
            self.push_extra(field.name(), &value.to_string());
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.push_extra(field.name(), &value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push_extra(field.name(), &value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let formatted = format!("{value:?}");
        let trimmed = formatted
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(&formatted);
        FieldCollector::record_str(self, field, trimmed);
    }
}

struct MobileLogLayer;

impl<S> Layer<S> for MobileLogLayer
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let mut collector = FieldCollector::default();
        attrs.record(&mut collector);
        if let Some(request_id) = collector.request_id
            && let Some(span) = ctx.span(id)
        {
            span.extensions_mut().insert(RequestId(request_id));
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let mut collector = FieldCollector::default();
        values.record(&mut collector);
        if let Some(request_id) = collector.request_id
            && let Some(span) = ctx.span(id)
        {
            span.extensions_mut().replace(RequestId(request_id));
        }
    }

    fn on_event(&self, event: &TracingEvent<'_>, ctx: Context<'_, S>) {
        // Filter at delivery time so changing subscriptions also affects previously seen callsites.
        if !REGISTERED.load(Ordering::Acquire) {
            return;
        }
        let queue = ACTIVE_QUEUE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let Some(queue) = queue else {
            return;
        };
        if level_rank(*event.metadata().level()) > queue.max_level {
            return;
        }

        let mut collector = FieldCollector::default();
        event.record(&mut collector);
        let request_id = collector.request_id.or_else(|| {
            ctx.event_scope(event)?
                .find_map(|span| span.extensions().get::<RequestId>().map(|id| id.0.clone()))
        });

        let mut message = collector.message.unwrap_or_default();
        if !collector.extras.is_empty() {
            if !message.is_empty() {
                message.push_str("; ");
            }
            message.push_str(&collector.extras);
        }

        let level = level_name(*event.metadata().level());
        let code = collector
            .code
            .or_else(|| collector.error_code.clone())
            .unwrap_or_else(|| "log".to_owned());

        let entry = LogEntry {
            version: 1,
            timestamp_ms: unix_timestamp_ms(),
            level,
            tag: event.metadata().target().to_owned(),
            code,
            message,
            request_id,
            source_url: collector.source_url,
            url: collector.url,
            host: collector.host,
            error_code: collector.error_code,
        };

        queue.push(entry);
    }
}

fn unix_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn level_rank(level: Level) -> u8 {
    match level {
        Level::ERROR => 1,
        Level::WARN => 2,
        Level::INFO => 3,
        Level::DEBUG | Level::TRACE => 4,
    }
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::ERROR => "ERROR",
        Level::WARN => "WARN",
        Level::INFO => "INFO",
        Level::DEBUG | Level::TRACE => "DEBUG",
    }
}

pub fn parse_level_rank(value: &str) -> Option<u8> {
    match value.trim().to_ascii_uppercase().as_str() {
        "ERROR" => Some(1),
        "WARN" => Some(2),
        "INFO" => Some(3),
        "DEBUG" => Some(4),
        _ => None,
    }
}

fn claim_listener() -> bool {
    REGISTERED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

fn release_listener() {
    *ACTIVE_QUEUE.lock().unwrap_or_else(|p| p.into_inner()) = None;
    REGISTERED.store(false, Ordering::Release);
}

fn string(value: &str) -> CString {
    CString::new(value).expect("log string contains no NUL")
}

fn log_json(entry: &LogEntry) -> CString {
    let raw = serde_json::to_string(entry).expect("log entry can be serialized");
    CString::new(raw).unwrap_or_else(|_| {
        string("{\"version\":1,\"level\":\"ERROR\",\"message\":\"invalid log\"}")
    })
}

fn install_queue(rank: u8) -> Arc<LogQueue> {
    let queue = Arc::new(LogQueue::new(rank));
    *ACTIVE_QUEUE.lock().unwrap_or_else(|p| p.into_inner()) = Some(queue.clone());
    queue
}

#[unsafe(no_mangle)]
unsafe extern "C" fn rpc_set_log_callback(
    minimum_level: *const c_char,
    callback: Option<LogCallback>,
    context: *mut c_void,
) -> *mut c_char {
    let Some(callback) = callback else {
        return string("a log callback is required").into_raw();
    };
    if minimum_level.is_null() {
        return string("minimum_level is required").into_raw();
    }
    let Ok(level_str) = unsafe { CStr::from_ptr(minimum_level) }.to_str() else {
        return string("minimum_level must be valid UTF-8").into_raw();
    };
    let Some(rank) = parse_level_rank(level_str) else {
        return string("minimum_level must be ERROR, WARN, INFO, or DEBUG").into_raw();
    };

    let mut state = CALLBACK.lock().unwrap();
    if !claim_listener() {
        return string(DUPLICATE).into_raw();
    }
    let queue = install_queue(rank);
    let worker_queue = queue.clone();
    let context = context as usize;
    let thread = std::thread::Builder::new()
        .name("rsproxycache-logs".into())
        .spawn(move || {
            while let Some(entry) = worker_queue.pop_blocking() {
                if !matches!(*CALLBACK.lock().unwrap(), State::Active(_)) {
                    break;
                }
                let json = log_json(&entry);
                callback(json.as_ptr(), context as *mut c_void);
            }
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
        });
    match thread {
        Ok(_) => {
            *state = State::Active(queue);
            ptr::null_mut()
        }
        Err(_) => {
            queue.close_and_clear();
            release_listener();
            string("could not start the log dispatcher").into_raw()
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn rpc_clear_log_callback(on_cleared: Option<LogCleared>, context: *mut c_void) {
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
            if let State::Active(queue) = prior {
                queue.close_and_clear();
            }
        }
    }
}

#[cfg(any(test, target_os = "android", target_env = "ohos"))]
mod pull {
    use super::*;

    struct LogReader {
        queue: Arc<LogQueue>,
        #[cfg(target_os = "android")]
        polled_drops: (u64, u64),
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn rpc_open_log_reader(minimum_level: *const c_char) -> *mut c_void {
        if minimum_level.is_null() {
            return ptr::null_mut();
        }
        let Ok(level_str) = unsafe { CStr::from_ptr(minimum_level) }.to_str() else {
            return ptr::null_mut();
        };
        let Some(rank) = parse_level_rank(level_str) else {
            return ptr::null_mut();
        };
        if !claim_listener() {
            return ptr::null_mut();
        }
        let queue = install_queue(rank);
        Box::into_raw(Box::new(LogReader {
            queue,
            #[cfg(target_os = "android")]
            polled_drops: (0, 0),
        }))
        .cast()
    }

    #[cfg(any(test, target_env = "ohos"))]
    #[unsafe(no_mangle)]
    extern "C" fn rpc_log_reader_can_clear(reader: *const c_void) -> bool {
        !reader.is_null() || !REGISTERED.load(Ordering::Acquire)
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn rpc_poll_log_reader(reader: *mut c_void) -> *mut c_char {
        if reader.is_null() {
            return ptr::null_mut();
        }
        let reader = unsafe { &mut *reader.cast::<LogReader>() };
        #[cfg(target_os = "android")]
        let entry = reader.queue.try_pop_for_delivery().map(|(entry, dropped)| {
            reader.polled_drops = dropped;
            entry
        });
        #[cfg(not(target_os = "android"))]
        let entry = reader.queue.try_pop();
        entry.map_or(ptr::null_mut(), |entry| log_json(&entry).into_raw())
    }

    #[cfg(target_os = "android")]
    #[unsafe(no_mangle)]
    unsafe extern "C" fn rpc_commit_log_delivery(reader: *mut c_void) {
        if let Some(reader) = unsafe { reader.cast::<LogReader>().as_mut() } {
            reader
                .queue
                .commit_dropped(std::mem::take(&mut reader.polled_drops));
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn rpc_close_log_reader(reader: *mut c_void) {
        if reader.is_null() {
            return;
        }
        let reader = unsafe { Box::from_raw(reader.cast::<LogReader>()) };
        reader.queue.close_and_clear();
        release_listener();
    }

    #[cfg(test)]
    #[test]
    fn log_drop_counts_survive_failed_delivery_and_ack_preserves_new_drops() {
        let queue = LogQueue::new(4);
        let log = LogEntry {
            version: 1,
            timestamp_ms: 0,
            level: "DEBUG",
            tag: "test".into(),
            code: "test".into(),
            message: "message".into(),
            request_id: None,
            source_url: None,
            url: None,
            host: None,
            error_code: None,
        };
        for _ in 0..QUEUE_CAPACITY + 1 {
            queue.push(log.clone());
        }

        let (rejected, _) = queue.try_pop_for_delivery().unwrap();
        assert!(rejected.message.contains("dropped_logs: low=1, high=0"));
        let (delivered, reported) = queue.try_pop_for_delivery().unwrap();
        assert!(delivered.message.contains("dropped_logs: low=1, high=0"));

        // A producer may refill the queue and drop more logs during the Binder call.
        for _ in 0..3 {
            queue.push(log.clone());
        }
        queue.commit_dropped(reported);
        let (next, reported) = queue.try_pop_for_delivery().unwrap();
        assert!(next.message.contains("dropped_logs: low=1, high=0"));
        queue.commit_dropped(reported);
        let (next, _) = queue.try_pop_for_delivery().unwrap();
        assert_eq!(next.message, "message");
    }

    #[cfg(test)]
    #[test]
    fn log_reader_filters_levels_and_releases_registration() {
        fn emit_debug() {
            tracing::debug!("repeated debug callsite");
        }

        let _dispatch = enter();
        unsafe {
            assert!(rpc_open_log_reader(c"INVALID".as_ptr()).is_null());
            let reader = rpc_open_log_reader(c"WARN".as_ptr());
            assert!(!reader.is_null());
            assert!(rpc_open_log_reader(c"INFO".as_ptr()).is_null());

            emit_debug();
            tracing::info!("ignored info");
            tracing::warn!(
                host = "cdn.example.com",
                code = "origin_host_denied",
                "blocked host"
            );

            let raw = rpc_poll_log_reader(reader);
            assert!(!raw.is_null());
            let text = CStr::from_ptr(raw).to_str().unwrap().to_owned();
            drop(CString::from_raw(raw));
            let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(parsed["version"], 1);
            assert_eq!(parsed["level"], "WARN");
            assert_eq!(parsed["code"], "origin_host_denied");
            assert_eq!(parsed["host"], "cdn.example.com");
            assert!(parsed["message"].as_str().unwrap().contains("blocked host"));
            assert!(rpc_poll_log_reader(reader).is_null());

            rpc_close_log_reader(reader);
            let replacement = rpc_open_log_reader(c"DEBUG".as_ptr());
            assert!(!replacement.is_null());
            let span = tracing::warn_span!("playback", request_id = 42u64);
            let _guard = span.enter();
            drop(span.clone());
            emit_debug();

            let raw = rpc_poll_log_reader(replacement);
            assert!(!raw.is_null());
            let text = CString::from_raw(raw);
            let parsed: serde_json::Value = serde_json::from_str(text.to_str().unwrap()).unwrap();
            assert_eq!(parsed["level"], "DEBUG");
            assert_eq!(parsed["requestId"], "42");
            rpc_close_log_reader(replacement);
        }
    }
}
