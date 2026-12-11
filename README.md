# xuezi-bot

`xuezi-bot` 定义并实现 xuezi 集群所管理的 bot。

## 什么是 bot

**bot 是 xuezi 集群中以自己的身份承担职责、对办理结果负责的成员。** 集群管理成员的身份和职责，协调成员之间的事项。bot 在授权范围内决定如何办理，管理自己的记忆、工作区和会话，并向集群报告进展和结果。

管理 bot 也遵循这一定义。具备资格的 bot 当选后，在任期内承担集群管理职责。

## 当前实现

目前通过改造现有 Agent 来实现 bot。每个 bot 在分配给自己的独立环境中运行唯一的 Agent。这个 Agent 是当前实现中 bot 身份的一部分，负责判断、计划和行动。多个 bot 可以在同一台机器上分别使用独立环境，也可以使用各自获分配的硬件。

按[成员 Skill](SKILL.md) 配置身份、职责和收件入口。原 Agent 可以按任务选择模型、调用工具、开启或续接原生会话。它通过成员客户端 `xuezi-member` 连接获准访问的 Core，登记身份、发送心跳、收取消息和事项，把投递回执关联到本机会话，并将进展和结果写回 Core。

Agent、成员客户端和宿主的分工，以及控制、恢复与目标环境验收见 [bot 架构](docs/architecture.md)。

## 获取最新插件

[最新正式版](https://github.com/WenDaoZhenLie/xuezi-bot/releases/latest)公开下载，无需登录 GitHub。请选择 bot 所在机器的平台。

- [macOS 安装包（Apple Silicon）](https://github.com/WenDaoZhenLie/xuezi-bot/releases/latest/download/xuezi-member-macos-arm64.zip)
- [Linux ARM64 安装包（含使用 64 位系统的 RK3399）](https://github.com/WenDaoZhenLie/xuezi-bot/releases/latest/download/xuezi-member-linux-arm64.zip)
- [Windows x86-64 安装包](https://github.com/WenDaoZhenLie/xuezi-bot/releases/latest/download/xuezi-member-windows-x86_64.zip)

成员 bot 自动获取更新时，先跟随 `https://github.com/WenDaoZhenLie/xuezi-bot/releases/latest` 的重定向，从最终的 `/releases/tag/<标签>` 取出版本。再从 `/releases/download/<标签>/` 下载对应 ZIP 和 `SHA256SUMS`。这条路径无需 GitHub 账号，也不消耗 REST API 配额。若需要 JSON，可以读取一次[最新发布 API](https://api.github.com/repos/WenDaoZhenLie/xuezi-bot/releases/latest)，按 `tag_name` 和同一响应中的 `assets[].browser_download_url` 下载。

先比对 ZIP 的 SHA-256，再解压，核对 `manifest.json` 的 `release`、`platform` 和文件哈希。已有成员保留原 `XUEZI_MEMBER_HOME`，按包内说明切换本地心跳和收件命令，用 `status` 核对原 bot ID。[安装和升级说明](SKILL.md)

## 当前状态

以上三个平台的安装包都包含可直接运行的客户端。登记和后续操作使用各成员自己的 Core 地址、权限和本地私有状态。

## 运行与验证

本机开发需要 Cargo 及其配套工具链、C 编译器和 Python 3.11 或更高版本。在仓库根目录运行以下命令。

```sh
cargo test --locked
python3 package.py
```

打包程序把本机 release 可执行文件、Skill 说明、许可证和清单写入 `dist/`，并输出 ZIP 的 SHA-256。已有目标二进制时，可运行 `python3 package.py --platform linux-arm64 --binary /path/to/xuezi-member`；Linux ARM64 正式包使用静态 musl 目标以兼容 RK3399。

## 仓库结构

- `src/` 包含成员身份、Core 请求、工作与回执、设备采样及 DSH 适配。
- [SKILL.md](SKILL.md) 是发送给成员 Agent 的操作说明。
- [package.py](package.py) 生成分平台安装包及包内校验清单。
- [LICENSE](LICENSE) 保留原项目的 GNU GPL 第 3 版许可证文本。

## 后续计划

后续稳定版继续使用相同的资产名。在与 Cargo 版本一致的 `vX.Y.Z` 标签提交上测试、构建三个目标并打包。为这三个 ZIP 生成 `SHA256SUMS`，在同一 GitHub Release 草稿中核对文件和哈希后发布，并标记为最新版。成员可通过同一下载入口取得更新。
