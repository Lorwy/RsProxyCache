package cn.gavinliu.rsproxycache;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.DeadObjectException;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.RemoteException;
import android.os.SystemClock;
import android.util.Log;
import java.util.Objects;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/** Holds one service binding for playback or explicit offline downloads. */
public final class ProxyCacheClient implements AutoCloseable {
    private static final ScheduledExecutorService EVENT_WORKER = Executors.newSingleThreadScheduledExecutor();
    public interface ReconnectListener {
        /** On the main thread. Resolve the original source again and resume at the saved position. */
        void onServiceReconnected();
    }

    /** Receives versioned JSON events on a Binder thread of the client process. */
    public interface EventListener {
        void onEvent(String eventJson);
    }

    private final class EventBridge extends IProxyCacheEvents.Stub {
        private final AtomicReference<EventListener> listener;
        private final IProxyCache service;

        EventBridge(IProxyCache service, EventListener listener) {
            this.service = service;
            this.listener = new AtomicReference<>(listener);
        }

        void deactivate() {
            listener.set(null);
        }

        @Override public void onEvent(long deliveryId, String eventJson) {
            EventListener current = listener.get();
            if (current == null || closed) return;
            try {
                current.onEvent(eventJson);
            } catch (RuntimeException error) {
                Log.w("RsProxyCache", "Event listener threw an exception", error);
            } finally {
                acknowledge(deliveryId);
            }
        }

        private void acknowledge(long deliveryId) {
            if (closed || listener.get() == null) return;
            try {
                service.acknowledgeEvent(this, deliveryId);
            } catch (RemoteException undelivered) {
                if (service.asBinder().isBinderAlive()) {
                    EVENT_WORKER.schedule(() -> acknowledge(deliveryId), 100, TimeUnit.MILLISECONDS);
                }
            }
        }
    }

    private final Context context;
    private final ReconnectListener listener;
    private IProxyCache remote;
    private IProxyCache reconnecting;
    private boolean bound, connectedBefore;
    private volatile boolean closed;
    private String failure;
    private final Object eventLock = new Object();
    private volatile EventBridge eventBridge; // Writes are guarded by eventLock.
    private volatile EventListener requestedEventListener; // Writes are guarded by eventLock.
    private Integer metricsIntervalMs;
    private volatile String eventSubscriptionError;

    private final ServiceConnection connection = new ServiceConnection() {
        @Override public void onServiceConnected(ComponentName name, IBinder binder) {
            boolean reconnected;
            IProxyCache service = IProxyCache.Stub.asInterface(binder);
            synchronized (ProxyCacheClient.this) {
                if (closed) return;
                reconnected = connectedBefore;
                connectedBefore = true;
                remote = reconnected ? null : service;
                reconnecting = reconnected ? service : null;
                if (!reconnected) ProxyCacheClient.this.notifyAll();
            }
            if (reconnected) EVENT_WORKER.execute(() -> finishReconnect(service));
        }

        @Override public void onServiceDisconnected(ComponentName name) {
            synchronized (ProxyCacheClient.this) {
                remote = null;
                reconnecting = null;
            }
        }

        @Override public void onBindingDied(ComponentName name) {
            synchronized (ProxyCacheClient.this) {
                if (closed) return;
                context.unbindService(this);
                bound = false;
                remote = null;
                reconnecting = null;
                bind();
            }
        }

        @Override public void onNullBinding(ComponentName name) {
            synchronized (ProxyCacheClient.this) {
                failure = "Cache service returned no binder";
                ProxyCacheClient.this.notifyAll();
            }
        }
    };

    public ProxyCacheClient(Context context) {
        this(context, null);
    }

    public ProxyCacheClient(Context context, ReconnectListener listener) {
        this.context = context.getApplicationContext();
        this.listener = listener;
        bind();
    }

    private synchronized void bind() {
        Intent intent = new Intent(context, ProxyCacheService.class);
        if (!context.bindService(intent, connection, Context.BIND_AUTO_CREATE)) {
            context.unbindService(connection);
            failure = "Cannot bind cache service";
            notifyAll();
            return;
        }
        bound = true;
    }

    /** Worker thread only. Waits for initial binding or reconnection, then signs the source. */
    public String playbackUrl(String source) {
        return call(service -> service.playbackUrl(source));
    }

    /** Worker thread only. Queries the published cache for a source URL. */
    public String cacheStatus(String source) {
        return call(service -> service.cacheStatus(source));
    }

    /** Worker thread only. Starts or joins an explicit download and returns its JSON status. */
    public String startDownload(String source, long bandwidth) {
        return call(service -> service.startDownload(source, bandwidth));
    }

    /** Worker thread only. Returns JSON status, or null if there is no task. */
    public String downloadProgress(String source) {
        return call(service -> service.downloadProgress(source));
    }

    /** Worker thread only. Requests cancellation and returns JSON status, or null if no task exists. */
    public String cancelDownload(String source) {
        return call(service -> service.cancelDownload(source));
    }

    /** Worker thread only. Sets the reporting interval for new requests. Accepts 500 or 1000 ms. */
    public void setMetricsIntervalMs(int intervalMs) {
        call(service -> {
            String error = service.setMetricsIntervalMs(intervalMs);
            if (error != null) throw new IllegalArgumentException(error);
            return null;
        });
        synchronized (this) {
            metricsIntervalMs = intervalMs;
        }
    }

    /** Worker thread only. One listener per client; the subscription survives reconnection. */
    public void setEventListener(EventListener listener) {
        Objects.requireNonNull(listener, "listener");
        IProxyCache service = awaitService();
        synchronized (eventLock) {
            if (eventBridge != null) throw new IllegalStateException("An event listener is already registered");
            EventBridge bridge = new EventBridge(service, listener);
            synchronized (this) {
                if (closed) throw new IllegalStateException("Cache client closed");
                if (remote != service) throw new IllegalStateException("Cache service disconnected");
                eventBridge = bridge;
            }
            try {
                requireEventSuccess(callRemote(service, current -> current.setEventListener(bridge)));
                requestedEventListener = listener;
                eventSubscriptionError = null;
            } catch (RuntimeException failure) {
                bridge.deactivate();
                eventBridge = null;
                throw failure;
            }
        }
    }

    /** Worker thread only. Suppresses queued callbacks and detaches the listener. */
    public void clearEventListener() {
        requireWorkerThread();
        synchronized (eventLock) {
            requestedEventListener = null;
            EventBridge bridge = eventBridge;
            if (bridge == null) {
                eventSubscriptionError = null;
                return;
            }
            bridge.deactivate();
            IProxyCache service;
            synchronized (this) {
                service = remote == bridge.service || reconnecting == bridge.service
                        ? bridge.service : null;
            }
            if (service != null) {
                requireEventSuccess(callRemote(service, current -> current.clearEventListener(bridge)));
            }
            eventBridge = null;
            eventSubscriptionError = null;
        }
    }

    /** Returns the last automatic subscription restore error, or null. */
    public String getEventSubscriptionError() {
        return eventSubscriptionError;
    }

    private static void requireEventSuccess(String error) {
        if (error != null) throw new IllegalStateException(error);
    }

    /** Keep playback calls waiting until the new process has applied the event settings. */
    private void finishReconnect(IProxyCache service) {
        synchronized (eventLock) {
            Integer interval;
            synchronized (this) {
                if (closed || reconnecting != service) return;
                interval = metricsIntervalMs;
            }
            try {
                if (interval != null) service.setMetricsIntervalMs(interval);
            } catch (RemoteException | RuntimeException disconnected) {
                Log.w("RsProxyCache", "Could not restore the metrics interval", disconnected);
            }
            if (!restoreEventListener(service)) return;
            synchronized (this) {
                if (closed || reconnecting != service) return;
                reconnecting = null;
                remote = service;
                notifyAll();
            }
        }
        if (listener != null) {
            new Handler(Looper.getMainLooper()).post(() -> {
                synchronized (ProxyCacheClient.this) {
                    if (closed || remote != service) return;
                }
                listener.onServiceReconnected();
            });
        }
    }

    private boolean restoreEventListener(IProxyCache service) {
        EventBridge previous = eventBridge;
        if (previous != null) previous.deactivate();
        EventListener requested = requestedEventListener;
        if (requested == null) {
            eventBridge = null;
            return true;
        }
        EventBridge restored = new EventBridge(service, requested);
        eventBridge = restored;
        try {
            requireEventSuccess(service.setEventListener(restored));
            eventSubscriptionError = null;
            return true;
        } catch (RuntimeException | RemoteException failure) {
            restored.deactivate();
            eventBridge = null;
            synchronized (this) {
                if (closed || reconnecting != service || failure instanceof DeadObjectException
                        || !service.asBinder().isBinderAlive()) return false;
                requestedEventListener = null;
                eventSubscriptionError = failure.getMessage() == null
                        ? "Could not restore the event subscription" : failure.getMessage();
            }
            Log.w("RsProxyCache", "Could not restore the event subscription", failure);
            return true;
        }
    }

    private interface ServiceCall {
        String run(IProxyCache service) throws RemoteException;
    }

    private static void requireWorkerThread() {
        if (Looper.myLooper() == Looper.getMainLooper())
            throw new IllegalStateException("Call the cache service on a worker thread");
    }

    private IProxyCache awaitService() {
        requireWorkerThread();
        synchronized (this) {
            long deadline = SystemClock.elapsedRealtime() + 15000;
            while (!closed && failure == null && remote == null) {
                long left = deadline - SystemClock.elapsedRealtime();
                if (left <= 0) throw new IllegalStateException("Timed out binding cache service");
                try {
                    wait(left);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    throw new IllegalStateException("Interrupted binding cache service", e);
                }
            }
            if (closed) throw new IllegalStateException("Cache client closed");
            if (failure != null) throw new IllegalStateException(failure);
            return remote;
        }
    }

    private String call(ServiceCall operation) {
        return callRemote(awaitService(), operation);
    }

    private static String callRemote(IProxyCache service, ServiceCall operation) {
        try {
            return operation.run(service);
        } catch (RemoteException e) {
            throw new IllegalStateException("Cache service disconnected", e);
        }
    }

    /** On the main thread, an active subscription is released in the background. */
    @Override public void close() {
        boolean shouldUnbind;
        boolean hasEvents;
        synchronized (this) {
            if (closed) return;
            closed = true;
            remote = null;
            reconnecting = null;
            metricsIntervalMs = null;
            shouldUnbind = bound;
            bound = false;
            hasEvents = eventBridge != null || requestedEventListener != null;
            notifyAll();
        }
        if (!hasEvents) {
            if (shouldUnbind) context.unbindService(connection);
        } else if (Looper.myLooper() == Looper.getMainLooper()) {
            EVENT_WORKER.execute(() -> finishClose(shouldUnbind));
        } else {
            finishClose(shouldUnbind);
        }
    }

    private void finishClose(boolean shouldUnbind) {
        try {
            synchronized (eventLock) {
                requestedEventListener = null;
                EventBridge bridge = eventBridge;
                eventBridge = null;
                if (bridge != null) {
                    bridge.deactivate();
                    if (bridge.service.asBinder().isBinderAlive()) {
                        String error = bridge.service.clearEventListener(bridge);
                        if (error != null) Log.w("RsProxyCache", "Could not release the event subscription: " + error);
                    }
                }
            }
        } catch (RemoteException disconnected) {
            Log.w("RsProxyCache", "Cache service disconnected while releasing the listener", disconnected);
        } finally {
            if (shouldUnbind) context.unbindService(connection);
        }
    }
}
