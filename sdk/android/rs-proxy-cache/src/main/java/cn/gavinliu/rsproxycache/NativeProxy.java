package cn.gavinliu.rsproxycache;

import java.nio.charset.StandardCharsets;

/** Accessed exclusively by ProxyCacheService. */
final class NativeProxy {
    static { System.loadLibrary("rsproxycache_jni"); }

    private NativeProxy() {}

    static byte[] utf8(String value) {
        if (value.indexOf(0) >= 0) throw new IllegalArgumentException("Embedded NUL");
        return (value + "\0").getBytes(StandardCharsets.UTF_8);
    }

    static native String nativeStart(byte[] directory, long capacity, byte[] hosts,
                                     byte[] headers, byte[] scope);
    static native String nativePlaybackUrl(byte[] source);
    static native String nativeDownloadStart(byte[] source, long bandwidth);
    static native String nativeDownloadProgress(byte[] source);
    static native String nativeDownloadCancel(byte[] source);
    static native void close();
}
