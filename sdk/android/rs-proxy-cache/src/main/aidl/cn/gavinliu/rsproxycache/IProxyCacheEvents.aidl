package cn.gavinliu.rsproxycache;

/** Carries versioned JSON proxy events from the cache process to a cache client. */
oneway interface IProxyCacheEvents {
    void onEvent(long deliveryId, String eventJson);
}
