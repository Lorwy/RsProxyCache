package cn.gavinliu.rsproxycache;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Private bound service in :rsproxycache. Start, signing and teardown run in lifecycle order. */
public final class ProxyCacheService extends Service {
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor();
    private Endpoint endpoint;

    private final class Endpoint extends IProxyCache.Stub {
        volatile boolean detached;
        ProxyCacheConfig activeConfig;

        @Override public String playbackUrl(String source) {
            return run(true, () -> requireSource(NativeProxy.nativePlaybackUrl(NativeProxy.utf8(source))));
        }

        @Override public String startDownload(String source, long bandwidth) {
            if (bandwidth < 0) throw new IllegalArgumentException("Negative HLS bandwidth");
            return run(true, () -> requireSource(NativeProxy.nativeDownloadStart(NativeProxy.utf8(source), bandwidth)));
        }

        @Override public String downloadProgress(String source) {
            return run(false, () -> NativeProxy.nativeDownloadProgress(NativeProxy.utf8(source)));
        }

        @Override public String cancelDownload(String source) {
            return run(false, () -> NativeProxy.nativeDownloadCancel(NativeProxy.utf8(source)));
        }

        private String requireSource(String result) {
            if (result == null) throw new IllegalArgumentException("Proxy unavailable or source invalid or disallowed");
            return result;
        }

        private String run(boolean start, Callable<String> operation) {
            Callable<String> work = () -> {
                if (detached) throw new IllegalStateException("Proxy connection closed");
                if (!(getApplication() instanceof ProxyCacheConfig.Provider)) {
                    throw new IllegalStateException("Application must implement ProxyCacheConfig.Provider");
                }
                ProxyCacheConfig.Provider provider = (ProxyCacheConfig.Provider)getApplication();
                ProxyCacheConfig config = provider.proxyCacheConfig();
                if (activeConfig == null && start) {
                    String error = NativeProxy.nativeStart(NativeProxy.utf8(config.directory), config.capacity,
                            NativeProxy.utf8(config.hosts), NativeProxy.utf8(config.headers),
                            NativeProxy.utf8(config.scope));
                    if (error != null) throw new IllegalStateException(error);
                    activeConfig = config;
                } else if (activeConfig != null && !activeConfig.matches(config)) {
                    throw new IllegalStateException("Proxy configuration changed; release all cache clients and rebind");
                }
                return activeConfig == null ? null : operation.call();
            };
            try {
                return WORKER.submit(work).get();
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                throw new IllegalStateException("Interrupted while opening proxy");
            } catch (ExecutionException e) {
                if (e.getCause() instanceof RuntimeException) throw (RuntimeException)e.getCause();
                throw new IllegalStateException("Native proxy unavailable");
            }
        }
    }

    @Override public IBinder onBind(Intent intent) {
        endpoint = new Endpoint();
        return endpoint;
    }

    private void detach() {
        Endpoint old = endpoint;
        if (old == null) return;
        if (old.detached) return;
        old.detached = true;
        WORKER.execute(() -> {
            if (old.activeConfig != null) {
                NativeProxy.close();
                old.activeConfig = null;
            }
        });
    }

    @Override public boolean onUnbind(Intent intent) {
        detach();
        return true;
    }

    @Override public void onRebind(Intent intent) {
        endpoint.detached = false;
    }

    @Override public void onDestroy() {
        detach();
        super.onDestroy();
    }
}
