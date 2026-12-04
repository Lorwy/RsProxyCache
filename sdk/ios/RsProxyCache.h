#pragma once
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* NULL means success. Release any returned error with rpc_free_string.
 * headers_json is an optional JSON object keyed by explicit HTTPS origin
 * ("https://host" or "https://host:port"), each value an object of fixed
 * headers; pass NULL to configure none. cache_scope is a non-sensitive label
 * bound to the cache directory, required when headers are configured; pass
 * NULL for the empty scope. */
char * _Nullable rpc_start(const char * _Nonnull directory, uint64_t capacity,
                           const char * _Nonnull hosts,
                           const char * _Nullable headers_json,
                           const char * _Nullable cache_scope);
/* NULL means the proxy is unavailable or the source is invalid or disallowed. */
char * _Nullable rpc_playback_url(const char * _Nonnull source);
void rpc_close(void);
void rpc_free_string(char * _Nullable value);

#ifdef __cplusplus
}
#endif
