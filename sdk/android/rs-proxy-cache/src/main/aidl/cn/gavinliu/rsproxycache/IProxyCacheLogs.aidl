package cn.gavinliu.rsproxycache;

/** Carries versioned JSON proxy logs from the cache process to a cache client. */
oneway interface IProxyCacheLogs {
    void onLog(long deliveryId, String logJson);
}
