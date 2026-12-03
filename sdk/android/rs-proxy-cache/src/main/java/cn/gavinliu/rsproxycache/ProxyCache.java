package cn.gavinliu.rsproxycache;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.util.Collections;
import java.util.List;
import java.util.Map;

import org.json.JSONObject;

/** Process-wide proxy. Perform startup and shutdown off the UI thread. */
public final class ProxyCache {
    static { System.loadLibrary("rsproxycache_jni"); }

    private ProxyCache() {}

    public static void start(File cacheDirectory, long capacityBytes, List<String> originHosts) {
        start(cacheDirectory, capacityBytes, originHosts, Collections.<String, String>emptyMap());
    }

    /**
     * Starts the proxy with fixed headers sent on every origin request, including
     * redirects, HLS resources and offline downloads. Values may be credentials;
     * keep them out of logs. Headers managed by the proxy (Host, Range,
     * Accept-Encoding, conditional and hop-by-hop headers) are rejected.
     */
    public static void start(File cacheDirectory, long capacityBytes, List<String> originHosts,
            Map<String, String> originHeaders) {
        if (capacityBytes < 0) throw new IllegalArgumentException("Negative cache capacity");
        for (String host : originHosts) {
            if (host.contains(",")) throw new IllegalArgumentException("Expected individual hosts");
        }
        byte[] headers = originHeaders.isEmpty()
                ? null : utf8(new JSONObject(originHeaders).toString());
        String error = nativeStart(utf8(cacheDirectory.getAbsolutePath()), capacityBytes,
                utf8(String.join(",", originHosts)), headers);
        if (error != null) throw new IllegalStateException(error);
    }

    public static String playbackUrl(String source) {
        String url = nativePlaybackUrl(utf8(source));
        if (url == null) throw new IllegalStateException("Proxy unavailable or source invalid or disallowed");
        return url;
    }

    public static native void close();

    /** Starts or joins an offline cache task and returns its JSON status. */
    public static String startDownload(String source, long bandwidth) {
        if (bandwidth < 0) throw new IllegalArgumentException("Negative HLS bandwidth");
        String status = nativeDownloadStart(utf8(source), bandwidth);
        if (status == null) throw new IllegalStateException("Proxy unavailable or source invalid or disallowed");
        return status;
    }

    /** Returns the task's JSON status, or null if there is no task. */
    public static String downloadProgress(String source) {
        return nativeDownloadProgress(utf8(source));
    }

    /** Requests cancellation and returns the current JSON status, or null if there is no task. */
    public static String cancelDownload(String source) {
        return nativeDownloadCancel(utf8(source));
    }

    private static byte[] utf8(String value) {
        if (value.indexOf(0) >= 0) throw new IllegalArgumentException("Embedded NUL");
        return (value + "\0").getBytes(StandardCharsets.UTF_8);
    }

    private static native String nativeStart(byte[] directory, long capacity, byte[] hosts, byte[] headers);
    private static native String nativePlaybackUrl(byte[] source);
    private static native String nativeDownloadStart(byte[] source, long bandwidth);
    private static native String nativeDownloadProgress(byte[] source);
    private static native String nativeDownloadCancel(byte[] source);
}
