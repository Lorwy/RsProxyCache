# RsProxyCache SDK

组件支持通过 HTTP Range 读取的单文件 MP4 和 HLS 点播。Android 的播放器绑定同一个私有 Service；iOS 和 HarmonyOS 在宿主进程内运行代理。请把缓存目录设置为 App 私有缓存目录，所有重定向目标也需要加入源站白名单。

在后台线程进行代理启停。启动成功后才生成代理播放地址，并直接把返回值交给播放器。代理重启后用原始源地址重新生成地址。源地址和代理播放地址可能包含凭据，应避免写入日志。

## Android

在 Android Studio 打开 [sdk/android](android)。Gradle 根工程包含两个模块。

- `:app` 是可直接运行的示例。输入 HTTP(S) MP4 或 HLS 点播地址，点击 **Play through proxy**。无 `.m3u8` 后缀时可勾选 **Force HLS**。跨域重定向或 HLS 资源跨域时，在 **Additional origin hosts** 中以逗号分隔填写额外主机名。
- `:rs-proxy-cache` 是 Android library。示例通过 `implementation project(':rs-proxy-cache')` 直接依赖该模块。Gradle 构建时会编译 Rust 和 JNI，并将原生库打包到 APK 和 AAR。

示例中的 **Browse cache files** 可打开 App 私有缓存目录，逐级浏览文件名和大小。点击 **Refresh** 可查看最新落盘结果。

源码构建使用 macOS 或 Linux 上的 POSIX shell。首次构建需要 JDK 17 或更新版本、Android SDK 36、NDK `28.2.13676358`，以及 Rust 工具链。Gradle 默认使用 Android SDK 中配置的 NDK，也可用 `ANDROID_NDK_HOME` 指定 NDK 路径。以下命令从仓库根目录执行。

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android i686-linux-android
sdk/android/gradlew -p sdk/android :app:assembleDebug :rs-proxy-cache:assembleRelease
```

示例 APK 位于 `sdk/android/app/build/outputs/apk/debug/app-debug.apk`。AAR 位于 `sdk/android/rs-proxy-cache/build/outputs/aar/rs-proxy-cache-release.aar`，支持 arm64-v8a、armeabi-v7a、x86_64 和 x86，最低版本为 API 24。也可以执行 `sh sdk/android/build.sh`，将 release AAR 导出到 `target/sdk/rs-proxy-cache.aar`。HTTPS 回源使用随组件打包的 WebPKI 公共根证书。

将 AAR 加入宿主依赖，并在宿主的 Android 网络安全配置中允许播放器对 `127.0.0.1` 发起明文 HTTP 请求。AAR 声明了 `INTERNET` 权限。可参考 [示例 App 的网络配置](android/app/src/main/res/xml/network_security_config.xml)。

```kotlin
import androidx.media3.common.MediaItem
import cn.gavinliu.rsproxycache.ProxyCacheClient
import cn.gavinliu.rsproxycache.ProxyCacheConfig
import android.app.Application
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

// 在 AndroidManifest 的 application 上声明 android:name=".App"。
class App : Application(), ProxyCacheConfig.Provider {
    override fun proxyCacheConfig() = ProxyCacheConfig(
        File(cacheDir, "video"), 64L * 1024 * 1024, listOf("media.example.com")
    )
}

// 每个播放器持有一个 client。主进程和子进程都可以先绑定。
val client = ProxyCacheClient(context) {
    // Service 意外重启后，在此重新执行下方的取址和 prepare，恢复到保存的播放位置。
}
val address = withContext(Dispatchers.IO) { client.playbackUrl(sourceUrl) }
player.setMediaItem(MediaItem.fromUri(address))
player.prepare()
player.play()

// 播放器销毁时：
player.release()
client.close()
```

SDK 通过显式 Intent 和 `BIND_AUTO_CREATE` 绑定 App 私有的 `:rsproxycache` 进程。Service 在工作线程从本进程的 Application 读取配置。首次取址时启动 Rust 代理，后续签发地址时核对配置，配置变更会拒绝签发。各播放器只传源地址。账号或白名单变更时，释放所有旧连接，再用新配置绑定；固定请求头和账号状态需要能在 Service 进程内读取。签名地址经 Binder 返回，视频数据通过回环 HTTP 读取。播放器释放自己的绑定后，其余进程仍能播放。最后一个绑定释放或其进程退出时，Service 关闭代理并中断在途读取，已提交的区间留在磁盘。宿主需在重新连接回调中从原始源地址取址，旧 URL 随代理实例失效。完整代码见 [示例播放器](android/app/src/main/java/cn/gavinliu/rpcacceptance/SampleActivity.java)。

明确指定首尾的 Range 只回源所请求的区间或其中缺失的部分。对开放区间和无 Range 的 GET，已知大小、支持区间且有强 ETag 的大文件按 256 KiB 窗口流式读取；冷启动通过 HEAD 判断源站能力。其他源站使用单个流式响应，播放器断开时停止读取。播放器主动缓冲以及 HTTP/TCP 在途数据仍会产生流量。播放到末尾可以自然收齐整个文件。HLS 只读取播放器实际请求的列表、分片和密钥。

Media3 播放 HLS 需要加入与播放器版本一致的 `media3-exoplayer-hls`。如果源地址没有 `.m3u8` 后缀，使用 `MediaItem.Builder().setUri(address).setMimeType(MimeTypes.APPLICATION_M3U8)` 传给播放器。HLS 的子列表、分片和密钥如果来自其他域名，也需在启动时配置其源站白名单。

在协程以外使用时，可在工作线程直接调用 `client.playbackUrl(sourceUrl)`。服务启动或签发地址失败时该方法抛出异常，HTTP 播放错误由播放器报告。

### Media3 验收

示例 App 的 debug 版本包含独立的自动验收入口。安装 debug APK 后，运行 `adb shell am start -n cn.gavinliu.rpcacceptance/.PlaybackActivity --es source <URL>`，传入支持 Range 的 HTTPS MP4。验收 App 会起播并跳到中间位置，可观察 `RpcAcceptance` 日志。切到后台并返回验证恢复。跨重启复用时，先确认目标区间已缓存，然后强制停止 App，再使用同一源地址播放并核对源站请求计数。

HLS 使用相同的 `source` 参数。可加 `--ez hls true` 显式设置 Media3 的媒体类型，并加 `--ez verifyTracks true` 在跳转成功后切换到可用的其他视频、音轨和字幕轨道，通过 `EventLogger` 检查实际加载的格式。验收已发布的明文 HLS 时，断网重启 App，使用同一个源地址生成新的代理播放地址。AES-128 HLS 的播放列表和密钥仍需回源。

执行 `:app:connectedDebugAndroidTest` 检查双进程绑定、最后解绑和代理进程重启。提供 instrumentation 参数 `-e origin <受控源站地址>` 可同时验收网络流量。源站的 `/video.mp4` 应只收到一次 `bytes=4000-4031`（32 字节）；用支持 Range、强 ETag 的大文件作为 `/slow.mp4`，限速发送以模拟播放中途解绑，并检查源站在发送完整文件前断开。

## iOS

用 Xcode 和对应的 Rust Apple targets 构建。

```sh
sh sdk/ios/build.sh
sh sdk/ios/verify-link.sh
```

将 `target/sdk/RsProxyCache.xcframework` 链接到 Swift 工程。最低版本为 iOS 15，支持 arm64 真机与 arm64、x86_64 模拟器。它是静态 XCFramework，在 Xcode 中选择 **Do Not Embed**。链接检查覆盖三个架构及播放和离线缓存接口。

```swift
import Foundation
import RsProxyCache

let directory = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
    .appendingPathComponent("video")
if let error = rpc_start(directory.path, 64 * 1024 * 1024, "media.example.com", nil, nil) {
    let message = String(cString: error)
    rpc_free_string(error)
    // 由宿主处理 message。
} else if let address = rpc_playback_url(sourceUrl) {
    let playbackAddress = String(cString: address)
    rpc_free_string(address)
    // 将 playbackAddress 交给播放器。
}
```

`rpc_playback_url` 返回空指针时，宿主可检查代理状态和源地址，并决定如何恢复。关闭代理时调用 `rpc_close()`。

## HarmonyOS

用 DevEco Studio 打开 [sdk/harmony](harmony)。`rs-proxy-cache` 是 HAR 库模块，将 Rust 代理与 NAPI 桥接一起打包。

源码构建使用 macOS 或 Linux 上的 POSIX shell。首次构建需要 DevEco Studio 5.0 或更新版本（自带 HarmonyOS SDK 的 native 工具链、hvigor 与 Node.js），以及 Rust 工具链。以下命令从仓库根目录执行。

```sh
rustup target add aarch64-unknown-linux-ohos x86_64-unknown-linux-ohos
sh sdk/harmony/build.sh
```

构建脚本先交叉编译 Rust 核心与 NAPI 桥接，再用 hvigor 组装 HAR，导出到 `target/sdk/rs-proxy-cache.har`。支持 arm64-v8a 真机与 x86_64 模拟器，最低版本为 API 12（HarmonyOS NEXT 5.0）。DevEco 未安装在默认路径时用 `DEVECO_HOME` 指定，native 工具链可用 `OHOS_NATIVE_HOME` 单独覆盖。HTTPS 回源与 Android 一样使用随组件打包的 WebPKI 公共根证书。

将 HAR 加入宿主依赖（`ohpm install ./rs-proxy-cache.har` 或 file 依赖），并在宿主模块声明 `ohos.permission.INTERNET` 权限。

```typescript
import { ProxyCache } from 'rs-proxy-cache';

// 在后台线程（TaskPool 或 Worker）初始化。
ProxyCache.start(getContext(this).cacheDir + '/video', 64 * 1024 * 1024, ['media.example.com']);
const address = ProxyCache.playbackUrl(sourceUrl);

// 将 address 交给 AVPlayer 播放。
```

AVPlayer 可直接播放 HLS；源地址没有 `.m3u8` 后缀时由代理按源站内容类型识别。子列表、分片和密钥来自其他域名时，同样需要在启动时配置源站白名单。宿主关闭最后一个播放器后，可以在后台线程调用 `ProxyCache.close()`。启动或地址生成错误以异常抛出，由宿主管理；播放中的请求错误通过播放器报告。

## 固定回源请求头

源站要求 `Referer`、`User-Agent`、`Cookie` 或 `Authorization` 等固定请求头时，可在启动时把它们绑定到显式的 HTTPS 源站（`https://主机` 或 `https://主机:端口`）。每次请求和每一跳重定向都按 scheme、主机和端口重新匹配，只有精确命中的 HTTPS 源站才附加对应请求头；明文 HTTP 和未绑定目标一律不附加。命中目标的播放、HLS 播放列表、分片、密钥、离线下载与缺口补齐携带同一组值，语义与独立服务的 `RPC_ORIGIN_HEADERS` 一致。

- Android：`ProxyCacheConfig(cacheDirectory, capacityBytes, originHosts, originHeaders, cacheScope)`，`originHeaders` 为 `Map<String, Map<String, String>>`（源站 → 请求头）；三参数构造函数使用空的回源请求头。
- HarmonyOS：`ProxyCache.start(cacheDirectory, capacityBytes, originHosts, originHeaders?, cacheScope?)`，`originHeaders` 为 `Record<string, Record<string, string>>`。
- iOS：`rpc_start` 第四个参数 `headers_json` 传按源站绑定的 JSON 对象字符串，例如 `"{\"https://media.example.com\":{\"Referer\":\"https://app.example/\"}}"`；传 `NULL` 表示不配置。第五个参数 `cache_scope` 传作用域标签。

`cacheScope` 是非敏感标签（例如账号标识）。非空作用域使用缓存根目录下的独立磁盘命名空间（`scoped/<作用域哈希>/`），缓存区间、整文件和已发布的离线内容都落在其中，与根目录布局和其他作用域互不可见，回滚到旧版 SDK 时旧加载器也看不到 scoped 数据。隔离以作用域标签为界：账号或授权范围变化（包括注销、移除凭据）时，宿主必须切换或清空 `cacheScope`，沿用原作用域不会自动失效，仍会命中旧凭据取回的内容；仅修改请求头配置也不会使同作用域的缓存失效。配置了请求头时必填。空作用域沿用根目录布局；无标记旧目录只能以空作用域继续复用。scoped 数据不会被旧版本自动清理，回收磁盘时手动删除对应命名空间目录。

`capacityBytes` 按当前作用域的命名空间计算，不是整个缓存根目录的总上限：每个作用域（含空作用域的根目录）各有独立配额和 LRU，多个作用域并存时磁盘总占用可达各配额之和。

请求头的值按凭据处理，避免写入日志。代理管理的请求头不可覆盖：`Host`、`Range`、`Accept-Encoding`、条件请求头（`If-*`）以及 `Connection`、`Content-Length`、`Transfer-Encoding` 等逐跳头，配置它们时启动失败。

## 离线缓存

Android SDK 只提供按需播放缓存。以下接口用于其他平台的显式整片下载。

| 操作 | HarmonyOS | iOS | 独立服务 |
| --- | --- | --- | --- |
| 开始 | `ProxyCache.startDownload(source, bandwidth)` | `rpc_download_start(source, bandwidth)` | `POST /rpc/v1/offline/{完整源地址}` |
| 查询 | `ProxyCache.downloadProgress(source)` | `rpc_download_progress(source)` | `GET /rpc/v1/offline/{完整源地址}` |
| 取消 | `ProxyCache.cancelDownload(source)` | `rpc_download_cancel(source)` | `DELETE /rpc/v1/offline/{完整源地址}` |

使用 HLS 主播放列表的 `BANDWIDTH` 指定清晰度。SDK 传 0 或 HTTP 请求省略 `X-RPC-Bandwidth` 时，优先选择最近播放的版本，首次选择带宽最低的版本。同一任务的并发请求共享进度。不同清晰度的请求在当前任务运行时收到 HTTP 409 或 SDK 返回的 `conflict: true`。

状态 JSON 包含 `state`、`processed_bytes` 和 `bandwidth`。处理字节数包括本地复用的数据。`state` 可为 `running`、`completed`、`cancelled`、`unsupported`、`insufficient_capacity` 或 `failed`。取消是异步的，可以继续查询直到任务结束。查询不存在的任务时，HTTP 返回 404，SDK 返回空值。iOS 调用方用 `rpc_free_string` 释放返回的 JSON 字符串。

只有缓存配额无法满足时才返回 `insufficient_capacity`。失败时可检查 `error_code`。磁盘写满为 `disk_full`，缓存写入或发布失败分别为 `cache_write_failed` 和 `publish_failed`。回源响应错误、超时和读取响应体失败分别为 `origin_response`、`origin_timeout` 和 `origin_body_failed`。若 DNS 解析结果全部被回源地址规则拒绝，则为 `origin_address_denied`。其他失败为 `download_failed`。

默认同时运行两个离线任务，另有 16 个等待名额。排队期间状态仍为 `running`，`queued` 为 `true`，可以取消。队列满时，HTTP 返回 429，SDK 返回 `state: "failed"` 和 `error_code: "queue_full"`，释放名额后可重试。独立服务可用 `RPC_DOWNLOAD_PARALLELISM` 和 `RPC_DOWNLOAD_QUEUE_CAPACITY` 调整这两个上限。

任务随代理进程结束，重新发起时复用有效数据。已发布的 MP4 和明文 HLS 优先按源地址的 `host/path` 保存在缓存根目录中，仍参与容量淘汰。需要长期保存时可复制媒体文件，复制 HLS 时需保留播放列表和资源之间的相对位置。
