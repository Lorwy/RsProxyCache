package cn.gavinliu.rpcacceptance;

import android.app.ActivityManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Handler;
import android.os.Looper;
import android.os.Messenger;
import android.os.SystemClock;
import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import cn.gavinliu.rsproxycache.ProxyCacheClient;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.Collections;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import org.json.JSONObject;
import org.junit.Assume;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import static org.junit.Assert.*;

@RunWith(AndroidJUnit4.class)
public class RangeServiceTest {
    private final Context app = InstrumentationRegistry.getInstrumentation().getTargetContext();
    private final String directory = "range-test-" + System.nanoTime();
    // Pass -e origin <controlled HTTP origin> to also exercise both players' Range reads.
    private final String origin = InstrumentationRegistry.getArguments().getString("origin");
    private final String source = (origin == null ? "https://example.org" : origin) + "/video.mp4";
    @Before public void configureService() throws IOException {
        SampleApplication.configure(app, directory, Collections.singletonList(android.net.Uri.parse(source).getHost()));
    }

    private static HttpURLConnection connect(String address, String method) throws Exception {
        HttpURLConnection http = (HttpURLConnection)new URL(address).openConnection();
        http.setConnectTimeout(1500);
        http.setReadTimeout(5000);
        http.setRequestMethod(method);
        return http;
    }

    // OPTIONS is handled before any origin lookup, so lifecycle tests also run offline.
    private static boolean serving(String address) throws Exception {
        HttpURLConnection http = connect(address, "OPTIONS");
        try {
            return http.getResponseCode() == 405;
        } catch (IOException unavailable) {
            return false;
        } finally {
            http.disconnect();
        }
    }

    @Test public void twoProcessesShareOneProxyUntilLastUnbind() throws Exception {
        String range = "bytes=4000-4031";
        byte[] expected = new byte[32];
        String address;
        ServiceConnection peer = new ServiceConnection() {
            public void onServiceConnected(ComponentName name, IBinder service) {}
            public void onServiceDisconnected(ComponentName name) {}
        };
        boolean bound = false;
        try (ProxyCacheClient first = new ProxyCacheClient(app, null)) {
            address = first.playbackUrl(source);
            if (origin != null) {
                HttpURLConnection http = connect(address, "GET");
                http.setRequestProperty("Range", range);
                try (DataInputStream input = new DataInputStream(http.getInputStream())) {
                    assertEquals(206, http.getResponseCode());
                    input.readFully(expected);
                    assertEquals(-1, input.read());
                } finally { http.disconnect(); }
            }
            ArrayBlockingQueue<Bundle> results = new ArrayBlockingQueue<>(1);
            Intent intent = new Intent(app, RangeProbeService.class)
                    .putExtra("source", source)
                    .putExtra("range", origin == null ? null : range)
                    .putExtra("reply", new Messenger(new Handler(Looper.getMainLooper(), message -> {
                        results.offer(message.getData());
                        return true;
                    })));
            bound = app.bindService(intent, peer, Context.BIND_AUTO_CREATE);
            assertTrue(bound);
            Bundle result = results.poll(20, TimeUnit.SECONDS);
            assertNotNull(result);
            assertNull(result.getString("error"));
            assertNotEquals(android.os.Process.myPid(), result.getInt("pid"));
            assertEquals(address, result.getString("address"));
            if (origin != null) assertArrayEquals(expected, result.getByteArray("bytes"));
            first.close();
            assertTrue(serving(address));
        } finally {
            if (bound) app.unbindService(peer);
        }
        long deadline = SystemClock.elapsedRealtime() + 5000;
        while (serving(address) && SystemClock.elapsedRealtime() < deadline) Thread.sleep(20);
        assertFalse(serving(address));
    }

    @Test public void lastUnbindInterruptsActiveOriginStream() throws Exception {
        Assume.assumeNotNull(origin);
        try (ProxyCacheClient client = new ProxyCacheClient(app, null)) {
            String address = client.playbackUrl(origin + "/slow.mp4");
            HttpURLConnection http = connect(address, "GET");
            http.setRequestProperty("Range", "bytes=32768-");
            try (InputStream input = http.getInputStream()) {
                assertEquals(206, http.getResponseCode());
                long length = http.getContentLengthLong();
                assertTrue(length > 256 * 1024);
                assertTrue(input.read() >= 0);
                client.close();
                int received = 1;
                byte[] buffer = new byte[8192];
                try {
                    int read;
                    while ((read = input.read(buffer)) != -1) received += read;
                } catch (java.net.SocketTimeoutException timeout) {
                    throw timeout;
                } catch (IOException closed) {
                    // HTTP may report premature EOF as an exception.
                }
                assertTrue(received < length);
                assertFalse(serving(address));
            } finally { http.disconnect(); }
        }
    }

    @Test public void offlineClientStartsWithoutPlayerAndSharesTaskState() throws Exception {
        Assume.assumeNotNull(origin);
        String slow = origin + "/slow.mp4";
        String video = origin + "/playable.mp4";
        try (ProxyCacheClient downloads = new ProxyCacheClient(app);
             ProxyCacheClient observer = new ProxyCacheClient(app)) {
            assertNull(observer.downloadProgress(slow));
            assertEquals("running", new JSONObject(downloads.startDownload(slow, 0)).getString("state"));
            assertEquals("running", new JSONObject(observer.downloadProgress(slow)).getString("state"));
            assertNotNull(observer.cancelDownload(slow));
            awaitState(downloads, slow, "cancelled");

            downloads.startDownload(video, 0);
            awaitState(observer, video, "completed");
            HttpURLConnection http = connect(observer.playbackUrl(video), "GET");
            http.setRequestProperty("Range", "bytes=0-31");
            try (DataInputStream input = new DataInputStream(http.getInputStream())) {
                assertEquals(206, http.getResponseCode());
                input.readFully(new byte[32]);
                assertEquals(-1, input.read());
            } finally {
                http.disconnect();
            }
        }
    }

    private static void awaitState(ProxyCacheClient client, String source, String expected) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + 30000;
        JSONObject status;
        do {
            status = new JSONObject(client.downloadProgress(source));
            String state = status.getString("state");
            if (expected.equals(state)) return;
            if (!"running".equals(state)) break;
            Thread.sleep(50);
        } while (SystemClock.elapsedRealtime() < deadline);
        fail("Expected " + expected + ", got " + status);
    }

    @Test public void activeServiceRejectsChangedConfiguration() throws Exception {
        try (ProxyCacheClient client = new ProxyCacheClient(app)) {
            String original = client.playbackUrl(source);
            SampleApplication.configure(app, directory + "-other",
                    Collections.singletonList(android.net.Uri.parse(source).getHost()));
            try {
                client.playbackUrl(source);
                fail("Expected configuration mismatch");
            } catch (IllegalStateException expected) {
                assertTrue(expected.getMessage().contains("configuration changed"));
            }
            configureService();
            assertEquals(original, client.playbackUrl(source));
        }
    }

    @Test public void serviceDeathReconnectsAndRotatesUrl() throws Exception {
        CountDownLatch rebound = new CountDownLatch(1);
        try (ProxyCacheClient client = new ProxyCacheClient(app, rebound::countDown)) {
            String first = client.playbackUrl(source);
            ActivityManager am = app.getSystemService(ActivityManager.class);
            String process = app.getPackageName() + ":rsproxycache";
            int pid = 0;
            for (ActivityManager.RunningAppProcessInfo info : am.getRunningAppProcesses()) {
                if (process.equals(info.processName)) pid = info.pid;
            }
            assertTrue(pid > 0);
            android.os.Process.killProcess(pid);
            assertTrue(rebound.await(20, TimeUnit.SECONDS));
            String second = client.playbackUrl(source);
            assertNotEquals(first, second);
            assertTrue(serving(second));
        }
    }
}
