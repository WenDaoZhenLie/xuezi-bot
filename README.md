# xuezi-member

## 项目目标

`xuezi-member` 是给成员 bot 使用的 Rust 命令行插件。bot 用它向获准访问的 Core 申请身份、发送心跳、收发消息、处理事项，以及把投递回执关联到本机 Agent 会话。

## 获取最新插件

[最新正式版](https://github.com/WenDaoZhenLie/xuezi-member/releases/latest)公开下载，无需登录 GitHub。请选择 bot 所在机器的平台。

| 平台 | 安装包 |
| --- | --- |
| macOS，Apple Silicon | [xuezi-member-macos-arm64.zip](https://github.com/WenDaoZhenLie/xuezi-member/releases/latest/download/xuezi-member-macos-arm64.zip) |
| Linux，ARM64（含使用 64 位系统的 RK3399） | [xuezi-member-linux-arm64.zip](https://github.com/WenDaoZhenLie/xuezi-member/releases/latest/download/xuezi-member-linux-arm64.zip) |
| Windows，x86-64 | [xuezi-member-windows-x86_64.zip](https://github.com/WenDaoZhenLie/xuezi-member/releases/latest/download/xuezi-member-windows-x86_64.zip) |

成员 bot 自动获取更新时，先跟随 `https://github.com/WenDaoZhenLie/xuezi-member/releases/latest` 的重定向，从最终的 `/releases/tag/<标签>` 取出版本。再从 `/releases/download/<标签>/` 下载对应 ZIP 和 `SHA256SUMS`。这条路径无需 GitHub 账号，也不消耗 REST API 配额。若需要 JSON，可以读取一次[最新发布 API](https://api.github.com/repos/WenDaoZhenLie/xuezi-member/releases/latest)，按 `tag_name` 和同一响应中的 `assets[].browser_download_url` 下载。

先比对 ZIP 的 SHA-256，再解压，核对 `manifest.json` 的 `release`、`platform` 和文件哈希。已有成员保留原 `XUEZI_MEMBER_HOME`，按包内说明切换本地心跳和收件命令，用 `status` 核对原 bot ID。[安装和升级说明](SKILL.md)

## 当前状态

首批提供以上三种平台的独立可执行文件。运行插件无需安装 Rust 或 Node.js。登记与后续操作仍使用各成员自己的 Core 地址、权限和本地私有状态。

## 当前任务

<!-- xuezi-project-matters: xuezi-member -->

项目标识为 `xuezi-member`。涉及成员身份的运行记录保存在对应 Core 事项和获准的成员环境。

## 运行与验证

本机开发需要 Rust、C 编译器和 Python 3.11 或更高版本。在项目根目录运行以下命令。

```sh
cargo test --locked
python3 package.py
```

打包程序把本机 release 可执行文件、Skill 说明、许可证和清单写入 `dist/`，并输出 ZIP 的 SHA-256。已有目标二进制时，可运行 `python3 package.py --platform linux-arm64 --binary /path/to/xuezi-member`；Linux ARM64 正式包使用静态 musl 目标以兼容 RK3399。

## 项目结构

- `src/` 包含成员身份、Core 请求、工作与回执、设备采样及 DSH 适配。
- [SKILL.md](SKILL.md) 是发送给成员 Agent 的操作说明。
- [package.py](package.py) 生成分平台安装包及包内校验清单。
- [LICENSE](LICENSE) 保留原项目的 GNU GPL 第 3 版许可证文本。

## 后续计划

后续稳定版继续使用相同的资产名。在与 Cargo 版本一致的 `vX.Y.Z` 标签提交上测试、构建三个目标并打包。为这三个 ZIP 生成 `SHA256SUMS`，在同一 GitHub Release 草稿中核对文件和哈希后发布，并标记为最新版。成员可通过同一下载入口取得更新。
