package cn.gavinliu.rpcacceptance;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Message;
import android.os.Messenger;
import android.os.RemoteException;
import cn.gavinliu.rsproxycache.ProxyCacheClient;
import java.io.DataInputStream;
import java.net.HttpURLConnection;
import java.net.URL;

/** Second player process for the instrumentation test. Its binding lives until unbind. */
public final class RangeProbeService extends Service {
    private ProxyCacheClient client;

    @Override public IBinder onBind(Intent intent) {
        Messenger reply = intent.getParcelableExtra("reply");
        String source = intent.getStringExtra("source");
        ProxyCacheClient session = new ProxyCacheClient(this, null);
        client = session;
        new Thread(() -> {
            Bundle result = new Bundle();
            try {
                String address = session.playbackUrl(source);
                String range = intent.getStringExtra("range");
                if (range != null) {
                    HttpURLConnection http = (HttpURLConnection)new URL(address).openConnection();
                    http.setRequestProperty("Range", range);
                    http.setReadTimeout(5000);
                    try (DataInputStream input = new DataInputStream(http.getInputStream())) {
                        if (http.getResponseCode() != 206) throw new IllegalStateException("Expected 206");
                        byte[] bytes = new byte[32];
                        input.readFully(bytes);
                        if (input.read() != -1) throw new IllegalStateException("Unexpected range length");
                        result.putByteArray("bytes", bytes);
                    } finally {
                        http.disconnect();
                    }
                }
                result.putString("address", address);
                result.putInt("pid", android.os.Process.myPid());
            } catch (Exception e) {
                result.putString("error", e.toString());
            }
            Message message = Message.obtain();
            message.setData(result);
            try {
                reply.send(message);
            } catch (RemoteException clientGone) {
                // The test's client process exited.
            }
        }).start();
        return new Binder();
    }

    @Override public void onDestroy() {
        client.close();
        super.onDestroy();
    }
}
