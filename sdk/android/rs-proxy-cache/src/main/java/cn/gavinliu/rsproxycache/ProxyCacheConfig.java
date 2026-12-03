package cn.gavinliu.rsproxycache;

import java.io.File;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;
import org.json.JSONObject;

/** Immutable configuration. All players bound to the service use the same configuration. */
public final class ProxyCacheConfig {
    /** Implement on the host Application. Called on the service worker when a player requests a URL. */
    public interface Provider {
        ProxyCacheConfig proxyCacheConfig();
    }

    final String directory, hosts, headers, scope;
    final long capacity;

    public ProxyCacheConfig(File directory, long capacity, List<String> hosts) {
        this(directory, capacity, hosts, Collections.emptyMap(), "");
    }

    public ProxyCacheConfig(File directory, long capacity, List<String> hosts,
            Map<String, Map<String, String>> originHeaders, String scope) {
        if (capacity < 0) throw new IllegalArgumentException("Negative cache capacity");
        TreeSet<String> names = new TreeSet<>();
        for (String host : hosts) {
            if (host.contains(",") || host.trim().isEmpty())
                throw new IllegalArgumentException("Expected individual origin hosts");
            names.add(host.trim().toLowerCase(Locale.ROOT));
        }
        TreeMap<String, Map<String, String>> bindings = new TreeMap<>();
        for (Map.Entry<String, Map<String, String>> entry : originHeaders.entrySet()) {
            bindings.put(entry.getKey(), new TreeMap<>(entry.getValue()));
        }
        this.directory = directory.getAbsolutePath();
        this.capacity = capacity;
        this.hosts = android.text.TextUtils.join(",", names);
        this.headers = bindings.isEmpty() ? "" : new JSONObject(bindings).toString();
        this.scope = java.util.Objects.requireNonNull(scope);
    }

    boolean matches(ProxyCacheConfig other) {
        return capacity == other.capacity && directory.equals(other.directory)
                && hosts.equals(other.hosts) && headers.equals(other.headers) && scope.equals(other.scope);
    }
}
