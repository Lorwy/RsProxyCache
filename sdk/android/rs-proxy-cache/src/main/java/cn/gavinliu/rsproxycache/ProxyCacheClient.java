package cn.gavinliu.rsproxycache;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.IBinder;
import android.os.Looper;
import android.os.RemoteException;
import android.os.SystemClock;
import android.util.Log;
import java.util.Objects;

/** Holds one service binding for playback or explicit offline downloads. */
public final class ProxyCacheClient implements AutoCloseable {
    public interface ReconnectListener {
        /** On the main thread. Resolve the original source again and resume at the saved position. */
        void onServiceReconnected();
    }

    /** Receives versioned JSON events on a Binder thread of the client process. */
    public interface EventListener {
        void onEvent(String eventJson);
    }

    private static final class EventBridge extends IProxyCacheEvents.Stub {
        private final EventListener listener;

        EventBridge(EventListener listener) {
            this.listener = listener;
        }

        @Override public void onEvent(String eventJson) {
            try {
                listener.onEvent(eventJson);
            } catch (RuntimeException error) {
                Log.w("RsProxyCache", "Event listener threw an exception", error);
            }
        }
    }

    private final Context context;
    private final ReconnectListener listener;
    private IProxyCache remote;
    private boolean bound, closed, connectedBefore;
    private String failure;
    private EventBridge eventBridge;
    private Integer metricsIntervalMs;

    private final ServiceConnection connection = new ServiceConnection() {
        @Override public void onServiceConnected(ComponentName name, IBinder binder) {
            boolean reconnected;
            IProxyCache service = IProxyCache.Stub.asInterface(binder);
            synchronized (ProxyCacheClient.this) {
                if (closed) return;
                remote = service;
                reconnected = connectedBefore;
                connectedBefore = true;
                ProxyCacheClient.this.notifyAll();
            }
            if (reconnected) restoreEventSettings(service);
            if (reconnected && listener != null) listener.onServiceReconnected();
        }

        @Override public void onServiceDisconnected(ComponentName name) {
            synchronized (ProxyCacheClient.this) { remote = null; }
        }

        @Override public void onBindingDied(ComponentName name) {
            synchronized (ProxyCacheClient.this) {
                if (closed) return;
                context.unbindService(this);
                bound = false;
                remote = null;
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
        EventBridge bridge = new EventBridge(listener);
        call(service -> {
            String error = service.setEventListener(bridge);
            if (error != null) throw new IllegalStateException(error);
            return null;
        });
        synchronized (this) {
            eventBridge = bridge;
        }
    }

    /** Worker thread only. Detaches the listener and discards events still queued in the cache process. */
    public void clearEventListener() {
        EventBridge bridge;
        synchronized (this) {
            bridge = eventBridge;
            eventBridge = null;
        }
        if (bridge == null) return;
        call(service -> service.clearEventListener(bridge));
    }

    /** A new cache process has no subscription and its interval is back to the default. */
    private void restoreEventSettings(IProxyCache service) {
        EventBridge bridge;
        Integer interval;
        synchronized (this) {
            bridge = eventBridge;
            interval = metricsIntervalMs;
        }
        try {
            if (interval != null) service.setMetricsIntervalMs(interval);
            if (bridge != null) service.setEventListener(bridge);
        } catch (RemoteException disconnected) {
            Log.w("RsProxyCache", "Could not restore the event subscription", disconnected);
        }
    }

    private interface ServiceCall {
        String run(IProxyCache service) throws RemoteException;
    }

    private String call(ServiceCall operation) {
        if (Looper.myLooper() == Looper.getMainLooper())
            throw new IllegalStateException("Call the cache service on a worker thread");
        IProxyCache service;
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
            service = remote;
        }
        try {
            return operation.run(service);
        } catch (RemoteException e) {
            throw new IllegalStateException("Cache service disconnected", e);
        }
    }

    @Override public synchronized void close() {
        if (closed) return;
        closed = true;
        remote = null;
        eventBridge = null;
        metricsIntervalMs = null;
        notifyAll();
        if (bound) context.unbindService(connection);
    }
}
