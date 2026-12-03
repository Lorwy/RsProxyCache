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
            Callable<String> sign = () -> {
                if (detached) throw new IllegalStateException("Proxy connection closed");
                if (!(getApplication() instanceof ProxyCacheConfig.Provider)) {
                    throw new IllegalStateException("Application must implement ProxyCacheConfig.Provider");
                }
                ProxyCacheConfig.Provider provider = (ProxyCacheConfig.Provider)getApplication();
                ProxyCacheConfig config = provider.proxyCacheConfig();
                if (activeConfig == null) {
                    String error = NativeProxy.nativeStart(NativeProxy.utf8(config.directory), config.capacity,
                            NativeProxy.utf8(config.hosts), NativeProxy.utf8(config.headers),
                            NativeProxy.utf8(config.scope));
                    if (error != null) throw new IllegalStateException(error);
                    activeConfig = config;
                } else if (!activeConfig.matches(config)) {
                    throw new IllegalStateException("Proxy configuration changed; release all players and rebind");
                }
                String url = NativeProxy.nativePlaybackUrl(NativeProxy.utf8(source));
                if (url == null) throw new IllegalArgumentException("Invalid or disallowed source");
                return url;
            };
            try {
                return WORKER.submit(sign).get();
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
