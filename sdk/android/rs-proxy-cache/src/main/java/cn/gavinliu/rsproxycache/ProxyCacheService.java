package cn.gavinliu.rsproxycache;

import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.os.RemoteCallbackList;
import android.os.RemoteException;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

/** Private bound service in :rsproxycache. Start, signing and teardown run in lifecycle order. */
public final class ProxyCacheService extends Service {
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor();
    /** Sole owner of the native event subscription: reader handles are only used on this thread. */
    private static final ScheduledExecutorService EVENTS = Executors.newSingleThreadScheduledExecutor(task -> {
        Thread thread = new Thread(task, "rsproxycache-events");
        thread.setDaemon(true);
        return thread;
    });
    private Endpoint endpoint;

    private final class Endpoint extends IProxyCache.Stub {
        volatile boolean detached;
        ProxyCacheConfig activeConfig;
        private final RemoteCallbackList<IProxyCacheEvents> eventCallbacks = new RemoteCallbackList<>();
        private long eventReader;
        private ScheduledFuture<?> eventPump;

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

        @Override public String setMetricsIntervalMs(int intervalMs) {
            return NativeProxy.nativeSetMetricsIntervalMs(intervalMs);
        }

        @Override public String setEventListener(IProxyCacheEvents listener) {
            if (listener == null) return "An event listener is required";
            if (detached) return "Proxy connection closed";
            if (eventCallbacks.getRegisteredCallbackCount() > 0) return "An event listener is already registered";
            eventCallbacks.register(listener);
            String settled = settleEvents();
            if (settled != null) eventCallbacks.unregister(listener);
            return settled;
        }

        @Override public String clearEventListener(IProxyCacheEvents listener) {
            if (listener != null) eventCallbacks.unregister(listener);
            settleEvents();
            return null;
        }

        /** Registration and clearing take effect before the call returns, so the pump must settle first. */
        private String settleEvents() {
            try {
                EVENTS.submit(this::pumpEvents).get(5, TimeUnit.SECONDS);
                return null;
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
                return "Interrupted while opening the event subscription";
            } catch (ExecutionException | TimeoutException busy) {
                return "Event subscription is busy";
            }
        }

        /** Drains the reader on the event thread and keeps it allocated only while a client is listening. */
        private void pumpEvents() {
            if (detached || eventCallbacks.getRegisteredCallbackCount() == 0) {
                if (detached) eventCallbacks.kill();
                if (eventReader != 0) {
                    NativeProxy.nativeCloseEventReader(eventReader);
                    eventReader = 0;
                }
                if (eventPump != null) {
                    eventPump.cancel(false);
                    eventPump = null;
                }
                return;
            }
            if (eventPump == null)
                eventPump = EVENTS.scheduleWithFixedDelay(this::pumpEvents, 25, 25, TimeUnit.MILLISECONDS);
            if (eventReader == 0) {
                eventReader = NativeProxy.nativeOpenEventReader();
                if (eventReader == 0) return;
            }
            for (int drained = 0; drained < 32; drained++) {
                String event = NativeProxy.nativePollEventReader(eventReader);
                if (event == null) return;
                int count = eventCallbacks.beginBroadcast();
                try {
                    for (int index = 0; index < count; index++) eventCallbacks.getBroadcastItem(index).onEvent(event);
                } catch (RemoteException disconnected) {
                    // The list drops the dead callback; the next pass releases the reader.
                } finally {
                    eventCallbacks.finishBroadcast();
                }
            }
        }

        /** Drops the client callbacks and releases the native subscription on the event thread. */
        void closeEvents() {
            EVENTS.execute(this::pumpEvents);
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
        old.closeEvents();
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
