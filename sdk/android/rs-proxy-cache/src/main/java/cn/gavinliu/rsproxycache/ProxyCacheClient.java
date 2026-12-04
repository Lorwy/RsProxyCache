package cn.gavinliu.rsproxycache;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.IBinder;
import android.os.Looper;
import android.os.RemoteException;
import android.os.SystemClock;

/** Holds one service binding for playback or explicit offline downloads. */
public final class ProxyCacheClient implements AutoCloseable {
    public interface ReconnectListener {
        /** On the main thread. Resolve the original source again and resume at the saved position. */
        void onServiceReconnected();
    }

    private final Context context;
    private final ReconnectListener listener;
    private IProxyCache remote;
    private boolean bound, closed, connectedBefore;
    private String failure;

    private final ServiceConnection connection = new ServiceConnection() {
        @Override public void onServiceConnected(ComponentName name, IBinder binder) {
            boolean reconnected;
            synchronized (ProxyCacheClient.this) {
                if (closed) return;
                remote = IProxyCache.Stub.asInterface(binder);
                reconnected = connectedBefore;
                connectedBefore = true;
                ProxyCacheClient.this.notifyAll();
            }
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
        notifyAll();
        if (bound) context.unbindService(connection);
    }
}
