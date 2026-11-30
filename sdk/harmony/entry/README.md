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
- `--ps rawUrl <url>` — debug hook: play a URL directly, bypassing the proxy.

Progress is reported through `hilog` with tag `RpcAcceptance`. A host script
can poll `hdc shell hilog -x -T RpcAcceptance` and assert the markers:

```
PROXY_STARTED → FIRST_FRAME PASS → SEEK PASS →
DOWNLOAD_STARTED → DOWNLOAD_CANCELLED → DOWNLOAD_COMPLETED →
FILE PASS → ACCEPTANCE PASSED
```

`ACCEPTANCE FAILED <reason>` terminates a run. Force-stop the app between runs
that change `source`, because the proxy is process-wide and starts once.

## Notes

- The OHOS build rewrites HLS playlists with absolute proxy URIs; the OHOS
  player resolves relative URIs against the proxy base path (which embeds the
  origin URL) into malformed URLs.
- The DevEco emulator image used for verification (HarmonyOS 7.0.0.107, API 26)
  has no MPEG-TS demuxer: HLS playback was verified with fMP4 segments. TS
  segments are delivered correctly by the proxy but rejected by the emulator
  media service (`5400106`, sniffer failure).