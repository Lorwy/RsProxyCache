//! OHOS-only bridge from the core's `tracing` events to hilog, so acceptance
//! runs can assert cache hits and origin fetches from the host. Other targets
//! keep their existing subscriber setup untouched.

use std::{ffi::CString, io::Write, sync::Once};

unsafe extern "C" {
    // @since 8, keeping the SDK's minimum API 12 (OH_LOG_PrintMsg is @since 18
    // and would raise the floor). The single variadic pointer is declared as a
    // fixed sixth parameter: on aarch64/x86_64 the first variadic argument uses
    // the same register/stack slot as a named one and no floating-point
    // variadic arguments are passed, so this is ABI-safe.
    fn OH_LOG_Print(
        kind: i32,
        level: i32,
        domain: u32,
        tag: *const std::ffi::c_char,
        fmt: *const std::ffi::c_char,
        message: *const std::ffi::c_char,
    ) -> i32;
}

const LOG_APP: i32 = 0;
const LOG_INFO: i32 = 4;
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
                OH_LOG_Print(
                    LOG_APP,
                    LOG_INFO,
                    0x0000,
                    TAG.as_ptr() as *const std::ffi::c_char,
                    c"%{public}s".as_ptr(),
                    message.as_ptr(),
                );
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
