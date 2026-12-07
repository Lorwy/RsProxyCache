# 移动端 SDK 的日志接入与分发

Rust 代理统一生成结构化诊断日志，由移动端 SDK 交给宿主接入各自的日志系统。内嵌代理使用自己的日志订阅器，OHOS 可同时输出 hilog。日志使用独立的监听器和有界队列，宿主可以按级别订阅，队列拥塞时优先保留警告和错误。播放事件及统计继续用于观测播放请求，事件定义见 [ADR 0011](0011-playback-events-and-metrics.md)。

iOS 用 CocoaPods 通过 HTTP `.zip` 压缩包（附带 SHA-256 校验，如 GitHub Releases）分发预编译 Rust Core 与 Swift/Objective-C 封装层，宿主最终集成动态 `RsProxyCache.framework`，进程内只加载一份 Framework，保证代理和监听状态唯一，同时避免大体积二进制进入 Git 历史。Android 以 Maven AAR 分发，沿用 Gradle 的依赖解析和版本管理。
