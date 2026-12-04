use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr,
    sync::mpsc,
    time::Duration,
};

unsafe extern "C" {
    fn rpc_set_event_callback(
        callback: Option<extern "C" fn(*const c_char, *mut c_void)>,
        context: *mut c_void,
    ) -> *mut c_char;
    fn rpc_clear_event_callback(callback: Option<extern "C" fn(*mut c_void)>, context: *mut c_void);
    fn rpc_start(
        path: *const c_char,
        capacity: u64,
        hosts: *const c_char,
        headers: *const c_char,
        scope: *const c_char,
    ) -> *mut c_char;
    fn rpc_close();
    fn rpc_playback_url(source: *const c_char) -> *mut c_char;
    fn rpc_cache_status(source: *const c_char) -> *mut c_char;
    fn rpc_free_string(value: *mut c_char);
}

struct CallbackState {
    events: mpsc::Sender<(String, bool)>,
    release: mpsc::Receiver<()>,
}

extern "C" fn event(json: *const c_char, context: *mut c_void) {
    let state = unsafe { &*context.cast::<CallbackState>() };
    let json = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    let _ = state.events.send((
        json.into_owned(),
        tokio::runtime::Handle::try_current().is_ok(),
    ));
    let _ = state.release.recv_timeout(Duration::from_secs(3));
}

extern "C" fn cleared(context: *mut c_void) {
    let send = unsafe { &*context.cast::<mpsc::Sender<()>>() };
    let _ = send.send(());
}

#[test]
fn native_listener_lives_across_close_and_clear_drains_only_the_inflight_callback() {
    // Keep the crate linked when using its C exports.
    let _link = rs_proxy_cache::events::subscribe_mobile_events();
    let directory = tempfile::tempdir().unwrap();
    let path = CString::new(directory.path().as_os_str().as_encoded_bytes()).unwrap();
    let (event_send, events) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let mut state = CallbackState {
        events: event_send,
        release: wait,
    };
    let (complete, completion) = mpsc::channel();
    unsafe {
        assert!(
            rpc_set_event_callback(Some(event), (&mut state as *mut CallbackState).cast())
                .is_null()
        );
        assert!(rpc_playback_url(ptr::null()).is_null());
        let (invalid, _) = events.recv_timeout(Duration::from_secs(2)).unwrap();
        let invalid: serde_json::Value = serde_json::from_str(&invalid).unwrap();
        assert_eq!(invalid["type"], "error");
        assert_eq!(invalid["payload"]["operation"], "playback_url");
        assert_eq!(invalid["payload"]["code"], "invalid_source_url");
        assert_eq!(invalid["payload"]["stage"], "validate");
        assert!(invalid["requestId"].is_null());
        assert!(invalid["sourceUrl"].is_null());
        assert!(invalid["payload"]["httpStatus"].is_null());
        release.send(()).unwrap();
        let source = c"https://example.com/private-path/movie.mp4?token=private-query";
        let error = rpc_start(
            path.as_ptr(),
            1024,
            c"example.com".as_ptr(),
            ptr::null(),
            ptr::null(),
        );
        assert!(error.is_null());
        let cache_status = rpc_cache_status(source.as_ptr());
        assert!(!cache_status.is_null());
        let status: serde_json::Value =
            serde_json::from_str(CStr::from_ptr(cache_status).to_str().unwrap()).unwrap();
        assert_eq!(status["complete"], false);
        assert_eq!(status["sourceId"].as_str().map(str::len), Some(64));
        rpc_free_string(cache_status);
        assert!(rpc_cache_status(c"https://disallowed.invalid/movie.mp4".as_ptr()).is_null());
        let url = rpc_playback_url(source.as_ptr());
        assert!(!url.is_null());
        rpc_free_string(url);
        rpc_close();
        assert!(rpc_cache_status(source.as_ptr()).is_null());
        assert!(rpc_playback_url(source.as_ptr()).is_null());
        let (json, in_runtime) = events.recv_timeout(Duration::from_secs(2)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["type"], "error");
        assert_eq!(json["payload"]["code"], "proxy_unavailable");
        assert_eq!(json["sourceUrl"], "https://example.com");
        assert_eq!(json["url"], "https://example.com");
        assert_eq!(json["sourceId"], status["sourceId"]);
        assert_eq!(json["resourceId"], status["sourceId"]);
        assert!(!json.to_string().contains("private-"));
        assert!(rpc_playback_url(source.as_ptr()).is_null());
        rpc_clear_event_callback(
            Some(cleared),
            (&complete as *const mpsc::Sender<()>).cast_mut().cast(),
        );
        assert!(completion.try_recv().is_err());
        let duplicate = rpc_set_event_callback(Some(event), ptr::null_mut());
        assert!(!duplicate.is_null());
        rpc_free_string(duplicate);
        release.send(()).unwrap();
        completion.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            !in_runtime,
            "host callback must be able to start or close the proxy"
        );
        assert!(events.try_recv().is_err());
        assert!(
            rpc_set_event_callback(Some(event), (&mut state as *mut CallbackState).cast())
                .is_null()
        );
        rpc_clear_event_callback(
            Some(cleared),
            (&complete as *const mpsc::Sender<()>).cast_mut().cast(),
        );
        completion.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}
