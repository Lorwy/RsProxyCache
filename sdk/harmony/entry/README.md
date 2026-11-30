# Emulator acceptance app

A minimal HarmonyOS app that exercises the `rs-proxy-cache` HAR end to end on a
DevEco emulator: proxy startup, AVPlayer first frame, mid-stream seek, offline
download with cancel/restart, published-file check, and replay from the cache
after a process restart.

## Build and sign

The app is not signed in the repository. To build a HAP locally:

1. Create a debug signing profile for a bundle name you own (DevEco Studio
   automatic signing works).
2. Temporarily set `AppScope/app.json5` `bundleName` to that profile's bundle
   name and add your `signingConfigs` to the root `build-profile.json5`
   (product `default` must reference it). Revert both files afterwards; never
   commit signing material.
3. Build the native libraries and the HAP:

   ```sh
   sh sdk/harmony/rs-proxy-cache/build-native.sh \
       sdk/harmony/rs-proxy-cache/libs "$DEVECO_SDK_HOME/openharmony/native"
   hvigorw --mode module -p module=entry@default -p product=default \
       -p buildMode=debug assembleHap --no-daemon
   ```

4. `hdc install -r entry/build/default/outputs/default/entry-default-signed.hap`

## Run

Launch with `aa start -a EntryAbility -b <bundleName>` and pass parameters:

- `--ps source <url>` — origin video URL (public host; the mobile FFI rejects
  private origins).
- `--ps cacheRun <name>` — cache directory suffix; reuse it across launches to
  verify persistence.
- `--ps downloadCycle true` — run the offline download cancel/restart cycle.
- `--ps hls true` — expect a published `.m3u8` instead of the source file name.
- `--ps fileCheck false` — skip the published-file assertion.
- `--pi cancelAfterBytes <n>` — cancel the first download after `n` bytes.
- `--pi expectedBytes <n>` — assert the published file size equals `n`
  (known source length); omit to only require a non-empty file.
- `--ps rawUrl <url>` — debug hook: play a URL directly, bypassing the proxy.

Progress is reported through `hilog` with tag `RpcAcceptance`. A host script
can poll `hdc shell hilog -x -T RpcAcceptance` and assert the markers:

```
PROXY_STARTED → FIRST_FRAME PASS → SEEK PASS →
DOWNLOAD_STARTED → DOWNLOAD_CANCELLED → DOWNLOAD_COMPLETED →
FILE PASS → ACCEPTANCE PASSED
```

The assertions are strict, so a run cannot pass without performing the action:

- `FIRST_FRAME` waits for the AVPlayer `startRenderFrame` event (a decoded video
  frame), not merely `prepared`/`playing`.
- `SEEK` issues a forward seek and waits for `seekDone`, asserting the landing
  position is within 1.5 s of a target at least 5 s ahead of the pre-seek
  position. Natural playback reaching the target does not satisfy it.
- `DOWNLOAD_CANCELLED` requires the `OfflineDownload` state to actually become
  `cancelled`; a missed cancel throws and fails the run.

`ACCEPTANCE FAILED <reason>` terminates a run. Force-stop the app between runs
that change `source`, because the proxy is process-wide and starts once.

## Proving a disk-cache hit after restart

Replay with the same `cacheRun` in a fresh process. The Rust core routes its
`tracing` logs to `hilog` under tag `RpcProxy` on OHOS. The bridge is opt-in:
the acceptance app calls `ProxyCache.enableAcceptanceLog()` before `start`;
the SDK never installs a global subscriber by default. Printing goes through
`rpc_hilog_print`, a fixed-signature wrapper in the N-API C bridge that calls
the official variadic `OH_LOG_Print` (@since 8) from C, so the x86_64 SysV
`%al` vector-register count is emitted correctly and the published .so keeps
the minimum API 12 (`OH_LOG_PrintMsg`, @since 18, is not used). A genuine
whole-file
disk hit logs `cache hit … partial=false` for the playback GETs and emits no
`cache miss` and no `origin response headers` in that phase. Assert all three
conditions from `hdc shell hilog -x -T RpcProxy` after clearing the log before
the replay; the `RpcAcceptance` markers alone do not prove the source of bytes.

## Consuming the packaged HAR from an external app

The entry module above depends on the SDK source directory for development.
To smoke-test the artifact an external app actually installs, build the HAR
(`sh sdk/harmony/build.sh` → `target/sdk/rs-proxy-cache.har`, an ohpm package
containing `ets/modules.abc` and both ABI `.so`), then create a separate host
project whose entry `oh-package.json5` depends on
`'rs-proxy-cache': 'file:<abs>/rs-proxy-cache.har'`, copy the entry `src/` and
`AppScope`, `ohpm install`, sign, `assembleHap`, install and run the same
acceptance. This exercises the packaged bytecode and native libraries rather
than the workspace sources.

## Notes

- The OHOS build rewrites HLS playlists with absolute proxy URIs; the OHOS
  player resolves relative URIs against the proxy base path (which embeds the
  origin URL) into malformed URLs.
- The DevEco emulator image used for verification (HarmonyOS 7.0.0.107, API 26)
  has no MPEG-TS demuxer: HLS playback was verified with fMP4 segments. TS
  segments are delivered correctly by the proxy but rejected by the emulator
  media service (`5400106`, sniffer failure).