package cn.gavinliu.rsproxycache;

interface IProxyCache {
    String playbackUrl(String source);
    String startDownload(String source, long bandwidth);
    @nullable String downloadProgress(String source);
    @nullable String cancelDownload(String source);
}
