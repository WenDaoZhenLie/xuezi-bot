# xuezi-bot 协作约定

本仓库定义 bot。[README 的「什么是 bot」](README.md#什么是-bot) 是定义的维护位置。当前实现包括现有 Agent 的接入配置、Rust 成员客户端和离线 Skill 安装包，成员命令和升级步骤以 [SKILL.md](SKILL.md) 为准。

修改客户端时，保留现有 SQLite 身份、待办投递和会话关联的升级语义。仅在隔离目录和获准的 Core 上验证身份操作。真实成员私钥、令牌、状态库和运行日志留在成员环境。

提交前运行 `cargo test --locked`，涉及分发时用 `python3 package.py` 生成并检查平台包。正式发布使用同一标签的源码、三个目标的安装包和 SHA-256 清单。发布与生产成员升级分别核验。
