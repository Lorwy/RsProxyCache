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
        start(cacheDirectory, capacityBytes, originHosts,
                Collections.<String, Map<String, String>>emptyMap(), "");
    }

    /**
     * Starts the proxy with fixed headers bound to explicit HTTPS origins.
     * originHeaders maps "https://host" or "https://host:port" to that origin's
     * headers; every request and redirect hop is re-matched, and plain HTTP or
     * unbound targets receive none of them. Values may be credentials; keep
     * them out of logs. Headers managed by the proxy (Host, Range,
     * Accept-Encoding, conditional and hop-by-hop headers) are rejected.
     *
     * cacheScope is a non-sensitive label (for example an account id) bound to
     * the cache directory; it is required when originHeaders is non-empty.
     * Reusing a directory under a different scope fails startup instead of
     * serving content fetched under previous credentials.
     */
    public static void start(File cacheDirectory, long capacityBytes, List<String> originHosts,
            Map<String, Map<String, String>> originHeaders, String cacheScope) {
        if (capacityBytes < 0) throw new IllegalArgumentException("Negative cache capacity");
        for (String host : originHosts) {
            if (host.contains(",")) throw new IllegalArgumentException("Expected individual hosts");
        }
        byte[] headers = originHeaders.isEmpty()
                ? null : utf8(new JSONObject(originHeaders).toString());
        String error = nativeStart(utf8(cacheDirectory.getAbsolutePath()), capacityBytes,
                utf8(String.join(",", originHosts)), headers, utf8(cacheScope));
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

    private static native String nativeStart(byte[] directory, long capacity, byte[] hosts, byte[] headers, byte[] scope);
    private static native String nativePlaybackUrl(byte[] source);
    private static native String nativeDownloadStart(byte[] source, long bandwidth);
    private static native String nativeDownloadProgress(byte[] source);
    private static native String nativeDownloadCancel(byte[] source);
}
