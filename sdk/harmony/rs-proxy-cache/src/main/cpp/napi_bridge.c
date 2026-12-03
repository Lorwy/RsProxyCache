#include <napi/native_api.h>
#include <hilog/log.h>
#include <stdint.h>
#include <stdlib.h>

extern char *rpc_start(const char *, uint64_t, const char *, const char *, const char *);
extern char *rpc_playback_url(const char *);
extern char *rpc_download_start(const char *, uint64_t);
extern char *rpc_download_progress(const char *);
extern char *rpc_download_cancel(const char *);
extern void rpc_close(void);
extern void rpc_free_string(char *);
extern void rpc_ohos_enable_acceptance_log(void);

/* Fixed-signature hilog wrapper for the Rust acceptance log bridge. Calling
 * the variadic OH_LOG_Print from C lets the compiler emit the correct
 * variadic sequence (including the x86_64 SysV %al vector-register count) and
 * uses the official header. OH_LOG_Print is @since 8, so the published .so
 * keeps the SDK's minimum API 12. */
void rpc_hilog_print(const char *tag, const char *message) {
    OH_LOG_Print(LOG_APP, LOG_INFO, 0x0000, tag, "%{public}s", message);
}

/* NAPI strings carry standard UTF-8, so supplementary characters survive
 * unchanged. Read the exact byte length and append the NUL Rust expects. */
static char *utf8_arg(napi_env env, napi_value value) {
    size_t length = 0;
    if (napi_get_value_string_utf8(env, value, NULL, 0, &length) != napi_ok) return NULL;
    char *buffer = malloc(length + 1);
    if (!buffer) return NULL;
    size_t copied = 0;
    if (napi_get_value_string_utf8(env, value, buffer, length + 1, &copied) != napi_ok) {
        free(buffer);
        return NULL;
    }
    return buffer;
}

/* Rust returns standard UTF-8; hand it to NAPI unchanged and free it. */
static napi_value string_or_null(napi_env env, char *value) {
    napi_value result = NULL;
    if (value) {
        napi_create_string_utf8(env, value, NAPI_AUTO_LENGTH, &result);
        rpc_free_string(value);
    }
    if (!result) napi_get_null(env, &result);
    return result;
}

static napi_value start(napi_env env, napi_callback_info info) {
    size_t argc = 5;
    napi_value args[5];
    napi_get_cb_info(env, info, &argc, args, NULL, NULL);
    if (argc < 3) {
        napi_throw_type_error(env, NULL, "expected directory, capacity and hosts");
        return NULL;
    }
    char *directory = utf8_arg(env, args[0]);
    char *hosts = utf8_arg(env, args[2]);
    int64_t capacity = -1;
    napi_get_value_int64(env, args[1], &capacity);
    if (!directory || !hosts || capacity < 0) {
        free(directory);
        free(hosts);
        napi_throw_type_error(env, NULL, "expected string directory, non-negative capacity and string hosts");
        return NULL;
    }
    /* Optional fourth argument: a JSON object of fixed headers keyed by
     * explicit HTTPS origin. Optional fifth: a non-sensitive cache scope. */
    char *headers = NULL;
    char *scope = NULL;
    if (argc > 3) {
        headers = utf8_arg(env, args[3]);
        if (!headers) {
            free(directory);
            free(hosts);
            napi_throw_type_error(env, NULL, "origin headers must be a string");
            return NULL;
        }
    }
    if (argc > 4) {
        scope = utf8_arg(env, args[4]);
        if (!scope) {
            free(directory);
            free(hosts);
            free(headers);
            napi_throw_type_error(env, NULL, "cache scope must be a string");
            return NULL;
        }
    }
    char *error = rpc_start(directory, (uint64_t)capacity, hosts, headers, scope);
    free(directory);
    free(hosts);
    free(headers);
    free(scope);
    return string_or_null(env, error);
}

static napi_value string_call(napi_env env, napi_callback_info info,
                              char *(*operation)(const char *)) {
    size_t argc = 1;
    napi_value args[1];
    napi_get_cb_info(env, info, &argc, args, NULL, NULL);
    if (argc < 1) {
        napi_throw_type_error(env, NULL, "expected source");
        return NULL;
    }
    char *source = utf8_arg(env, args[0]);
    if (!source) {
        napi_throw_type_error(env, NULL, "source must be a string");
        return NULL;
    }
    char *result = operation(source);
    free(source);
    return string_or_null(env, result);
}

static napi_value playback_url(napi_env env, napi_callback_info info) {
    return string_call(env, info, rpc_playback_url);
}

static napi_value download_start(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value args[2];
    napi_get_cb_info(env, info, &argc, args, NULL, NULL);
    if (argc < 2) {
        napi_throw_type_error(env, NULL, "expected source and bandwidth");
        return NULL;
    }
    char *source = utf8_arg(env, args[0]);
    int64_t bandwidth = -1;
    napi_get_value_int64(env, args[1], &bandwidth);
    if (!source || bandwidth < 0) {
        free(source);
        napi_throw_type_error(env, NULL, "expected string source and non-negative bandwidth");
        return NULL;
    }
    char *result = rpc_download_start(source, (uint64_t)bandwidth);
    free(source);
    return string_or_null(env, result);
}

static napi_value download_progress(napi_env env, napi_callback_info info) {
    return string_call(env, info, rpc_download_progress);
}

static napi_value download_cancel(napi_env env, napi_callback_info info) {
    return string_call(env, info, rpc_download_cancel);
}

static napi_value close_proxy(napi_env env, napi_callback_info info) {
    rpc_close();
    napi_value undefined = NULL;
    napi_get_undefined(env, &undefined);
    return undefined;
}

/* Opt-in: installs the process-wide acceptance hilog subscriber. The SDK does
 * not call this by default, so normal consumers get no global subscriber. */
static napi_value enable_acceptance_log(napi_env env, napi_callback_info info) {
    rpc_ohos_enable_acceptance_log();
    napi_value undefined = NULL;
    napi_get_undefined(env, &undefined);
    return undefined;
}

static napi_value init(napi_env env, napi_value exports) {
    napi_property_descriptor desc[] = {
        {"start", NULL, start, NULL, NULL, NULL, napi_default, NULL},
        {"playbackUrl", NULL, playback_url, NULL, NULL, NULL, napi_default, NULL},
        {"downloadStart", NULL, download_start, NULL, NULL, NULL, napi_default, NULL},
        {"downloadProgress", NULL, download_progress, NULL, NULL, NULL, napi_default, NULL},
        {"downloadCancel", NULL, download_cancel, NULL, NULL, NULL, napi_default, NULL},
        {"close", NULL, close_proxy, NULL, NULL, NULL, napi_default, NULL},
        {"enableAcceptanceLog", NULL, enable_acceptance_log, NULL, NULL, NULL, napi_default, NULL},
    };
    napi_define_properties(env, exports, sizeof(desc) / sizeof(desc[0]), desc);
    return exports;
}

static napi_module rpc_module = {
    .nm_version = 1,
    .nm_flags = 0,
    .nm_filename = NULL,
    .nm_register_func = init,
    .nm_modname = "rsproxycache_napi",
    .nm_priv = NULL,
    .reserved = {0},
};

__attribute__((constructor)) static void register_module(void) {
    napi_module_register(&rpc_module);
}