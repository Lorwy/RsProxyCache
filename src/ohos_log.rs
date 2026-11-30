//! OHOS-only, opt-in bridge from the core's `tracing` events to hilog, so
//! acceptance runs can assert cache hits and origin fetches from the host.
//! It is installed only when the app explicitly calls `enableAcceptanceLog`;
//! the SDK never installs a global subscriber by default. Other targets keep
//! their existing subscriber setup untouched.
//!
//! Printing goes through `rpc_hilog_print`, a fixed-signature wrapper defined
//! in the N-API C bridge that calls the official variadic `OH_LOG_Print`
//! (@since 8) from C. Rust never declares or calls a C variadic function, so
//! the x86_64 SysV `%al` vector-register count is emitted correctly by the C
//! compiler and the published .so keeps the minimum API 12.

use std::{ffi::CString, io::Write, sync::Once};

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

pub(crate) fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::level_filters::LevelFilter::DEBUG)
            .with_ansi(false)
            .with_writer(HilogMaker)
            .finish();
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
}
