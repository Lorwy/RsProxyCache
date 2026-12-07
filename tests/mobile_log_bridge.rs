use std::{
    ffi::{CStr, CString, c_char, c_void},
    io::{Read, Write},
    net::TcpStream,
    ptr,
    sync::mpsc,
    time::Duration,
};

unsafe extern "C" {
    fn rpc_set_log_callback(
        minimum_level: *const c_char,
        callback: Option<extern "C" fn(*const c_char, *mut c_void)>,
        context: *mut c_void,
    ) -> *mut c_char;
    fn rpc_clear_log_callback(callback: Option<extern "C" fn(*mut c_void)>, context: *mut c_void);
    fn rpc_start(
        directory: *const c_char,
        capacity: u64,
        hosts: *const c_char,
        headers: *const c_char,
        scope: *const c_char,
    ) -> *mut c_char;
    fn rpc_playback_url(source: *const c_char) -> *mut c_char;
    fn rpc_close();
    fn rpc_free_string(value: *mut c_char);
}

struct LogCallbackState {
    logs: mpsc::Sender<String>,
    release: mpsc::Receiver<()>,
}

extern "C" fn on_log(json: *const c_char, context: *mut c_void) {
    let state = unsafe { &*context.cast::<LogCallbackState>() };
    let json = unsafe { CStr::from_ptr(json) }
        .to_string_lossy()
        .into_owned();
    let _ = state.logs.send(json);
    let _ = state.release.recv_timeout(Duration::from_secs(3));
}

extern "C" fn on_cleared(context: *mut c_void) {
    let send = unsafe { &*context.cast::<mpsc::Sender<()>>() };
    let _ = send.send(());
}

fn request(address: &str, path: &str, expected_status: u16) {
    let mut connection = TcpStream::connect(address).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    write!(
        connection,
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    connection.read_to_string(&mut response).unwrap();
    assert!(
        response.starts_with(&format!("HTTP/1.1 {expected_status} ")),
        "{response}"
    );
}

#[test]
fn native_log_callback_filters_levels_rejects_duplicates_and_drains_inflight() {
    assert!(rs_proxy_cache::mobile_log::parse_level_rank("INFO").is_some());

    tracing::subscriber::set_global_default(tracing::subscriber::NoSubscriber::default()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = CString::new(directory.path().as_os_str().as_encoded_bytes()).unwrap();
    unsafe {
        assert!(rpc_start(path.as_ptr(), 1024, c"*".as_ptr(), ptr::null(), ptr::null()).is_null());
    }
    struct Shutdown;
    impl Drop for Shutdown {
        fn drop(&mut self) {
            unsafe { rpc_close() };
        }
    }
    let _shutdown = Shutdown;
    let proxy_url = unsafe {
        let raw = rpc_playback_url(c"http://127.0.0.1/media.mp4".as_ptr());
        assert!(!raw.is_null());
        let value = CStr::from_ptr(raw).to_str().unwrap().to_owned();
        rpc_free_string(raw);
        value
    };
    let (address, playback_path) = proxy_url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();

    let (log_send, logs) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let mut state = LogCallbackState {
        logs: log_send,
        release: wait,
    };
    let (complete, completion) = mpsc::channel();

    unsafe {
        let invalid = rpc_set_log_callback(
            c"TRACE".as_ptr(),
            Some(on_log),
            (&mut state as *mut LogCallbackState).cast(),
        );
        assert!(!invalid.is_null());
        rpc_free_string(invalid);

        let err = rpc_set_log_callback(
            c"WARN".as_ptr(),
            Some(on_log),
            (&mut state as *mut LogCallbackState).cast(),
        );
        assert!(err.is_null());

        let dup = rpc_set_log_callback(
            c"INFO".as_ptr(),
            Some(on_log),
            (&mut state as *mut LogCallbackState).cast(),
        );
        assert!(!dup.is_null());
        rpc_free_string(dup);

        request(address, "/missing", 404);
        assert!(logs.try_recv().is_err());
        request(address, &format!("/{playback_path}"), 502);

        let first = logs.recv_timeout(Duration::from_secs(2)).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(parsed["version"], 1);
        assert_eq!(parsed["level"], "WARN");
        assert!(
            parsed["message"]
                .as_str()
                .unwrap()
                .contains("playback request failed")
        );
        assert!(parsed["requestId"].is_string());

        // Clear while callback is still blocked waiting for `release`.
        rpc_clear_log_callback(
            Some(on_cleared),
            (&complete as *const mpsc::Sender<()>).cast_mut().cast(),
        );
        assert!(completion.try_recv().is_err());

        release.send(()).unwrap();
        completion.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(logs.try_recv().is_err());

        // Re-register with DEBUG after clear completes.
        let err = rpc_set_log_callback(
            c"DEBUG".as_ptr(),
            Some(on_log),
            (&mut state as *mut LogCallbackState).cast(),
        );
        assert!(err.is_null());
        request(address, "/missing", 404);
        let debug_log = logs.recv_timeout(Duration::from_secs(2)).unwrap();
        let debug_parsed: serde_json::Value = serde_json::from_str(&debug_log).unwrap();
        assert_eq!(debug_parsed["level"], "DEBUG");
        assert!(
            debug_parsed["message"]
                .as_str()
                .unwrap()
                .contains("response headers ready")
        );
        assert!(debug_parsed["requestId"].is_string());
        release.send(()).unwrap();

        rpc_clear_log_callback(
            Some(on_cleared),
            (&complete as *const mpsc::Sender<()>).cast_mut().cast(),
        );
        completion.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}
