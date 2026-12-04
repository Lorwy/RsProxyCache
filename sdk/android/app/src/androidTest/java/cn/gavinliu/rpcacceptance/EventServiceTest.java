package cn.gavinliu.rpcacceptance;

import android.app.ActivityManager;
import android.content.Context;
import android.os.SystemClock;
import androidx.test.ext.junit.runners.AndroidJUnit4;
import androidx.test.platform.app.InstrumentationRegistry;
import cn.gavinliu.rsproxycache.ProxyCacheClient;
import java.io.DataInputStream;
import java.io.IOException;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import org.json.JSONObject;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import static org.junit.Assert.*;

@RunWith(AndroidJUnit4.class)
public class EventServiceTest {
    private final Context app = InstrumentationRegistry.getInstrumentation().getTargetContext();
    private final String directory = "event-test-" + System.nanoTime();
    // Pass -e origin <controlled HTTP origin> to also exercise origin byte accounting.
    private final String origin = InstrumentationRegistry.getArguments().getString("origin");
    private final String source = (origin == null ? "https://example.org" : origin) + "/video.mp4";
    private final List<JSONObject> received = Collections.synchronizedList(new ArrayList<>());

    @Before public void configureService() throws IOException {
        received.clear();
        SampleApplication.configure(app, directory, Collections.singletonList(android.net.Uri.parse(source).getHost()));
    }

    private void record(String eventJson) {
        try {
            received.add(new JSONObject(eventJson));
        } catch (org.json.JSONException malformed) {
            System.err.println("Malformed proxy event: " + eventJson);
        }
    }

    private JSONObject await(String type, long millis) throws Exception {
        long deadline = SystemClock.elapsedRealtime() + millis;
        while (SystemClock.elapsedRealtime() < deadline) {
            for (JSONObject event : received) {
                if (type.equals(event.optString("type"))) {
                    assertEquals(1, event.getInt("version"));
                    return event;
                }
            }
            Thread.sleep(20);
        }
        return null;
    }

    private static String describe(List<JSONObject> events) {
        StringBuilder text = new StringBuilder();
        for (JSONObject event : events) text.append(event.optString("type")).append(' ');
        return text.toString();
    }

    // A failing origin still produces the request lifecycle, so these checks run without a controlled origin.
    private void readRange(String address) {
        try {
            HttpURLConnection http = (HttpURLConnection)new URL(address).openConnection();
            http.setConnectTimeout(1500);
            http.setReadTimeout(5000);
            http.setRequestProperty("Range", "bytes=0-31");
            try {
                if (http.getResponseCode() == 206) new DataInputStream(http.getInputStream()).readFully(new byte[32]);
            } finally {
                http.disconnect();
            }
        } catch (IOException originUnavailable) {
            // Reported through the event stream instead.
        }
    }

    @Test public void listenerReceivesRequestLifecycleAcrossProcesses() throws Exception {
        try (ProxyCacheClient client = new ProxyCacheClient(app)) {
            client.setEventListener(this::record);
            readRange(client.playbackUrl(source));
            JSONObject started = await("request_started", 10000);
            assertNotNull("Expected request_started, saw " + describe(received), started);
            assertEquals(source, started.getString("sourceUrl"));
            assertEquals(source, started.getString("url"));
            JSONObject payload = started.getJSONObject("payload");
            assertEquals("GET", payload.getString("method"));
            assertEquals("media", payload.getString("category"));
            assertEquals("bytes=0-31", payload.getString("range"));
            String requestId = started.getString("requestId");
            JSONObject finished = await("request_finished", 10000);
            assertNotNull("Expected request_finished, saw " + describe(received), finished);
            assertEquals(requestId, finished.getString("requestId"));
            JSONObject terminal = finished.getJSONObject("payload");
            String reason = terminal.getString("reason");
            assertTrue(Arrays.asList("success", "cancelled", "failed").contains(reason));
            assertTrue(reason + " reported " + terminal,
                    "success".equals(reason) == terminal.getLong("originBytes") + terminal.getLong("localBytes") >= 32);
            if (origin != null) {
                JSONObject bytes = await("origin_bytes", 10000);
                assertNotNull("Expected origin_bytes, saw " + describe(received), bytes);
                assertEquals(requestId, bytes.getString("requestId"));
                assertEquals(32L, bytes.getJSONObject("payload").getLong("deltaBytes"));
                assertTrue(bytes.getJSONObject("payload").getDouble("bytesPerSecond") > 0);
                assertEquals("success", reason);
                assertTrue(terminal.getString("originBytes"), terminal.getLong("originBytes") >= 32);
            }
        }
    }

    @Test public void oneListenerPerClientAndSubscriptionReopensOnClear() throws Exception {
        try (ProxyCacheClient client = new ProxyCacheClient(app)) {
            client.setEventListener(this::record);
            try {
                client.setEventListener(this::record);
                fail("Expected a duplicate listener to be rejected");
            } catch (IllegalStateException expected) {
                assertTrue(expected.getMessage(), expected.getMessage().contains("already registered"));
            }
            client.clearEventListener();
            received.clear();
            client.setEventListener(this::record);
            readRange(client.playbackUrl(source));
            assertNotNull("Expected events after re-registering, saw " + describe(received),
                    await("request_started", 10000));
        }
    }

    @Test public void oneSubscriptionPerCacheProcessAcrossClients() throws Exception {
        try (ProxyCacheClient player = new ProxyCacheClient(app);
             ProxyCacheClient observer = new ProxyCacheClient(app)) {
            player.setEventListener(this::record);
            try {
                observer.setEventListener(this::record);
                fail("Expected the second client to be rejected");
            } catch (IllegalStateException expected) {
                assertTrue(expected.getMessage(), expected.getMessage().contains("already registered"));
            }
            player.clearEventListener();
            observer.setEventListener(this::record);
            readRange(observer.playbackUrl(source));
            assertNotNull("Expected the replacement client to receive events, saw " + describe(received),
                    await("request_started", 10000));
        }
    }

    @Test public void restartedCacheProcessKeepsDeliveringEvents() throws Exception {
        CountDownLatch rebound = new CountDownLatch(1);
        try (ProxyCacheClient client = new ProxyCacheClient(app, rebound::countDown)) {
            client.setEventListener(this::record);
            readRange(client.playbackUrl(source));
            assertNotNull("Expected events before the restart, saw " + describe(received),
                    await("request_started", 10000));
            ActivityManager am = app.getSystemService(ActivityManager.class);
            String process = app.getPackageName() + ":rsproxycache";
            int pid = 0;
            for (ActivityManager.RunningAppProcessInfo info : am.getRunningAppProcesses()) {
                if (process.equals(info.processName)) pid = info.pid;
            }
            assertTrue(pid > 0);
            android.os.Process.killProcess(pid);
            assertTrue(rebound.await(20, TimeUnit.SECONDS));
            received.clear();
            readRange(client.playbackUrl(source));
            JSONObject started = await("request_started", 15000);
            assertNotNull("Expected events after the cache process restarted, saw " + describe(received), started);
            assertEquals(source, started.getString("sourceUrl"));
        }
    }
}
