package cn.gavinliu.rsproxycache;

import cn.gavinliu.rsproxycache.IProxyCacheEvents;

interface IProxyCache {
    String playbackUrl(String source);
    String startDownload(String source, long bandwidth);
    @nullable String downloadProgress(String source);
    @nullable String cancelDownload(String source);
    @nullable String setMetricsIntervalMs(int intervalMs);
    @nullable String setEventListener(IProxyCacheEvents listener);
    @nullable String clearEventListener(IProxyCacheEvents listener);
}
