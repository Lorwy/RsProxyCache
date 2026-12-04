package cn.gavinliu.rpcacceptance;

import android.app.Application;
import android.content.Context;
import cn.gavinliu.rsproxycache.ProxyCacheConfig;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

/** The sample takes its allowlist from the UI. Both app processes read the same private file. */
public final class SampleApplication extends Application implements ProxyCacheConfig.Provider {
    private static final String SETTINGS = "sample-origin-hosts";

    static void configure(Context context, String directory, List<String> hosts) throws IOException {
        File settings = new File(context.getFilesDir(), SETTINGS);
        File temporary = File.createTempFile(SETTINGS, ".tmp", context.getFilesDir());
        try {
            try (DataOutputStream out = new DataOutputStream(new FileOutputStream(temporary))) {
                out.writeUTF(directory);
                out.writeInt(hosts.size());
                for (String host : hosts) out.writeUTF(host);
            }
            if (!temporary.renameTo(settings)) throw new IOException("Could not save proxy settings");
        } finally {
            temporary.delete();
        }
    }

    @Override public ProxyCacheConfig proxyCacheConfig() {
        try (DataInputStream in = new DataInputStream(new FileInputStream(new File(getFilesDir(), SETTINGS)))) {
            File directory = new File(getCacheDir(), in.readUTF());
            int size = in.readInt();
            List<String> hosts = new ArrayList<>();
            for (int i = 0; i < size; i++) hosts.add(in.readUTF());
            return new ProxyCacheConfig(directory, 64L << 20, hosts);
        } catch (IOException e) {
            throw new IllegalStateException("Select an origin before starting playback", e);
        }
    }
}
