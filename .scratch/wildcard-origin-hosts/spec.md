# 源站白名单支持子域通配与全放行

Status: ready-for-agent

## 背景

回源白名单只支持精确主机名。302 调度型 CDN 的落点节点域名不可枚举（PCDN/多厂商随机节点），
精确列表无法覆盖，业务无法接入。讨论结论：保留白名单能力，把匹配规则扩展为三档，
由接入方显式选择安全档位；不引入 trust-redirects 之类的隐式放行开关。

## 规则语义

`RPC_ORIGIN_HOSTS` 与移动端 SDK `originHosts` 沿用逗号分隔字符串，忽略大小写：

- `media.example.com` —— 精确匹配单个主机名（现有行为）。
- `*.example.com` —— 子域通配：按点边界匹配任意层级子域（`a.example.com`、`a.b.example.com`），
  不含裸域 `example.com`，不匹配 `evilexample.com`。通配只允许最左侧一个 `*.`；
  后缀仅允许字母、数字、`-`、`.`，不得为空标签或前后导点。
- `*` —— 放行全部主机，必须单独配置，与其他规则混写时启动报错。

非法规则（`a*.com`、`*.`、`*..com`、`*.com.`、`*.*.com`、含空白/URL 保留字符的精确条目）启动报错。
空配置仍按现有调用方报错（`RPC_ORIGIN_HOSTS must contain at least one host` / `source hosts are required`）。

## 安全边界（不变）

- scheme 仅 http/https、禁 userinfo、禁 `#`/`\`，每一跳重定向重新校验主机规则。
- 公网地址过滤不变：`*` 不放宽 `RPC_ALLOW_PRIVATE_ORIGINS`，SSRF 打内网仍被默认拒绝。
- `*` 是接入方显式放弃入口域名限制；内嵌代理入口仍由实例签名把关。
- 缓存行为不变：完整缓存重播不回源、照常命中；缺口补齐按最终源地址 + 强 ETag 判定身份，
  落点签名变化使部分缓存作废重下（redirect_demo.py 场景 8/9 实测确认）。

## 验收

- Rust 单测：三档匹配语义、点边界、裸域排除、大小写、`*` 单独配置、非法规则报错、空配置。
- 集成测试（tests/playback.py）：`*` 放行白名单外主机（localhost）、`*` 下私网地址仍默认拒绝、
  `*` 下 denied-redirect 放行、通配规则不命中 IP 主机、混写/非法规则启动报错。
- SDK API 不变（字符串透传，仅校验逗号）。
- 文档：README 规则说明、ADR 0009、GLOSSARY 术语「源站白名单」。