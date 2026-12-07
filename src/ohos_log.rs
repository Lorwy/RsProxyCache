//! OHOS-only, opt-in bridge from the core's `tracing` events to hilog, so
//! acceptance runs can assert cache hits and origin fetches from the host.
//! The app explicitly enables this sink with `enableAcceptanceLog`. It shares
//! the mobile proxy's scoped dispatcher with the log callback.
//!
//! Printing goes through `rpc_hilog_print`, a fixed-signature wrapper defined
//! in the N-API C bridge that calls the official variadic `OH_LOG_Print`
//! (@since 8) from C. Rust never declares or calls a C variadic function, so
//! the x86_64 SysV `%al` vector-register count is emitted correctly by the C
//! compiler and the published .so keeps the minimum API 12.

use std::{
    ffi::CString,
    io::Write,
    sync::atomic::{AtomicBool, Ordering},
};

use tracing::Subscriber;
use tracing_subscriber::{Layer, filter::dynamic_filter_fn, registry::LookupSpan};

static ENABLED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn rpc_hilog_print(tag: *const std::ffi::c_char, message: *const std::ffi::c_char);
}

const TAG: &[u8] = b"RpcProxy\0";

struct HilogLine(Vec<u8>);

impl Write for HilogLine {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for HilogLine {
    fn drop(&mut self) {
        while matches!(self.0.last(), Some(b'\n' | b'\r')) {
            self.0.pop();
        }
        if self.0.is_empty() {
            return;
        }
        if let Ok(message) = CString::new(self.0.clone()) {
            unsafe {
                rpc_hilog_print(TAG.as_ptr() as *const std::ffi::c_char, message.as_ptr());
            }
        }
    }
}

struct HilogMaker;

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for HilogMaker {
    type Writer = HilogLine;

    fn make_writer(&'a self) -> Self::Writer {
        HilogLine(Vec::new())
    }
}

pub(crate) fn enable() {
    ENABLED.store(true, Ordering::Release);
}

pub(crate) fn layer<S>() -> impl Layer<S>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(HilogMaker)
        .with_filter(dynamic_filter_fn(|metadata, _| {
            ENABLED.load(Ordering::Acquire) && *metadata.level() <= tracing::Level::DEBUG
        }))
}
