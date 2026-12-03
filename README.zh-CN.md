# What is this?

**直接在资源管理器、终端或 MCP 客户端中，向语言模型询问你的文件。**

[English](README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

[![CI](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml/badge.svg)](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml)
[![Releases](https://img.shields.io/github/v/release/LevapVeeskela/lv24-what-is-this)](https://github.com/LevapVeeskela/lv24-what-is-this/releases)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE-APACHE)

What is this? 将选中的本地文件和文件夹转换为受限、可审查的语言模型上下文。你可以使用自己的云端 API 或本地推理服务，无需注册账户、订阅或使用特定的专有模型服务。

> 本 README 描述当前源代码。已发布的版本可能尚未包含所有新功能；安装后使用新参数或新界面之前，请查看[发行说明](https://github.com/LevapVeeskela/lv24-what-is-this/releases)。

![浅色工作台、选中文件与快捷提示词](docs/screenshots/welcome-zh-CN.png)

## 功能

| 界面 | 功能 |
|---|---|
| Windows 桌面 | 从资源管理器启动、拖放、查看及编辑上下文、选择提供商和模型、流式 Markdown 对话、取消/重试/重新生成、浅色/深色/系统主题 |
| CLI | 单次问答、交互式对话、JSON 或带版本的 NDJSON、离线上下文预览、Shell 自动补全、提供商配置与诊断 |
| MCP | 通过 stdio 提供四个工具、结构化问答/预览结果、进度通知和取消 |
| 核心 | 并行文件分类、上下文限制、经校验的词法索引、可选本地向量嵌入、历史投影与压缩、模型列表重试 |
| 本地推理 | 发现 Ollama、LM Studio、vLLM 和 llama.cpp；显式启用语义重排序或服务端分词 |

## 截图

以下是实际 Tauri/WebView2 界面的截图，使用合成文件及确定性的演示提供商。示例回答仅用于演示，不是模型质量基准。

| 深色对话 | 骨架屏加载状态 |
|---|---|
| ![深色主题对话](docs/screenshots/chat-dark.png) | ![等待首个 token 时的骨架屏](docs/screenshots/loading-dark.png) |

![提供商设置与本地服务发现](docs/screenshots/settings-light.png)

新版界面提供快捷提示词（填入输入框而非直接发送）、无障碍加载状态、上下文卡片、易读的 Markdown 表格与代码，以及减少动画支持。英语、俄语和简体中文具有相同的功能。

## 安装

从 [GitHub Releases](https://github.com/LevapVeeskela/lv24-what-is-this/releases) 下载压缩包，解压到可信目录。请保持 GUI 包中的文件在一起；需要时将 CLI 目录加入 PATH。

| 平台 | 发布文件 |
|---|---|
| Windows x86_64 桌面 + CLI + MCP | `what-is-this-windows-x86_64-gui.zip` |
| Windows x86_64 无界面 | `what-is-this-windows-x86_64.zip` |
| Linux x86_64 无界面 | `what-is-this-linux-x86_64.zip` |

Windows 桌面需要 WebView2。已发布的 Windows 二进制文件和安装程序尚无 Authenticode 签名；发行清单签名是另一种机制，因此可能出现 SmartScreen 提示。目前尚未发布 macOS/Linux 原生桌面集成或 ARM64 软件包。

```sh
what-is-this --version
what-is-this config validate
```

## 快速开始

**桌面：** 启动 `WhatIsThis.exe`，完成设置向导，选择提供商和模型，再将文件/文件夹拖入窗口，或使用资源管理器菜单打开所选内容。发送之前展开 **显示文件**，查看纳入、截断与跳过原因。

**本地模型：** 启动推理服务并确认所需模型可用。以 Ollama 为例：

```sh
what-is-this providers discover
what-is-this setup --preset ollama --provider ollama --model qwen3:8b --skip-verify
what-is-this doctor --network
what-is-this ask -q "这个项目有什么用途？" .
what-is-this chat --provider ollama .
```

交互式对话中，每行是一个问题；`:reset` 清空历史，`:quit` 退出。对话历史有大小限制，不会持久化。

**云端模型：** 运行 `what-is-this setup` 进入交互式向导，或在使用 `--key-env` 之前设置对应的环境变量。例如：

```sh
what-is-this setup --preset openai --provider openai --model gpt-4o --key-env OPENAI_API_KEY --skip-verify
```

请使用你实际可用的模型 ID。设置向导或 `providers models <id> --refresh` 可检查模型列表。

## 提供商

支持三种适配器：`openai_compat`、`anthropic` 和 `gemini`。内置预设：

| 预设 | 默认端点 | 密钥引用 |
|---|---|---|
| ollama | http://127.0.0.1:11434/v1 | none |
| lm-studio | http://127.0.0.1:1234/v1 | none |
| vllm | http://127.0.0.1:8000/v1 | none |
| llama-cpp | http://127.0.0.1:8080/v1 | none |
| openai | https://api.openai.com/v1 | OPENAI_API_KEY |
| anthropic | https://api.anthropic.com/v1 | ANTHROPIC_API_KEY |
| gemini | https://generativelanguage.googleapis.com/v1beta | GEMINI_API_KEY |
| openrouter | https://openrouter.ai/api/v1 | OPENROUTER_API_KEY |
| groq | https://api.groq.com/openai/v1 | GROQ_API_KEY |
| mistral | https://api.mistral.ai/v1 | MISTRAL_API_KEY |
| deepseek | https://api.deepseek.com/v1 | DEEPSEEK_API_KEY |
| xai | https://api.x.ai/v1 | XAI_API_KEY |
| together | https://api.together.xyz/v1 | TOGETHER_API_KEY |
| fireworks | https://api.fireworks.ai/inference/v1 | FIREWORKS_API_KEY |
| custom | 指定 --base-url | keyring / env / none |

预设只是默认配置，并不包含模型或免费 API 访问权限。本地发现无需凭据，探测四个标准回环端点；成功列出模型不代表一定可以生成回答。

## 上下文与高级 CLI

```sh
what-is-this context preview --provider ollama .
what-is-this context preview --provider ollama --content-relevant -q "authentication" .
what-is-this ask --relevant -q "在哪里处理错误？" src/
what-is-this ask --content-relevant -q "在哪里验证凭据？" src/
what-is-this ask --json -q "总结这些文件" .
what-is-this ask --ndjson -q "总结这些文件" .
what-is-this completions powershell
```

预览完全离线。JSON 包含回答、模型、可选 token 用量及逐文件统计；NDJSON 输出 start/delta/done 事件。上下文统计仅包含大小和状态，不包含文件正文。普通模式将流式回答写入 stdout，诊断信息写入 stderr。

**可选本地语义搜索：** 配置独立的、无需密钥和自定义请求头的 OpenAI 兼容向量嵌入提供商，使用回环 IP 的 `/v1` 端点。需要 BGE-M3 等专用嵌入模型，而非任意聊天模型。

```sh
what-is-this ask --embedding-provider local-embedding -q "在哪里验证凭据？" src/
what-is-this ask --provider llama-cpp --local-tokenizer -q "解释这段代码" src/
what-is-this chat --provider llama-cpp --local-tokenizer --compact-history src/
```

语义模式从词法排序候选中选取最多 32 个非直接选中的文件，使用受限 UTF-8 摘录、余弦相似度和加权倒数排名融合进行重排序。必须启用敏感文件过滤并禁止跟随符号链接；不会隐式回退到云端。嵌入服务会接收问题和摘录，因此应选择可信服务。服务端分词要求唯一匹配的模型、已知上下文窗口及 llama.cpp 兼容的模板/分词 API。初始上下文组装仍使用估算值。历史压缩使用明确标记的原文摘录，而非模型生成的摘要。

## MCP 集成

Claude Code / Claude Desktop 和支持 `mcpServers` 的其他客户端：

```json
{
  "mcpServers": {
    "what-is-this": {
      "command": "C:\\path\\to\\what-is-this.exe",
      "args": ["mcp"]
    }
  }
}
```

OpenCode：

```json
{"mcp":{"what-is-this":{"type":"local","command":["C:\\path\\to\\what-is-this.exe","mcp"]}}}
```

Codex：

```toml
[mcp_servers.what-is-this]
command = "C:\\path\\to\\what-is-this.exe"
args = ["mcp"]
```

请替换为真实可执行文件路径（Linux/macOS 使用正斜杠）。也可使用独立的 `what-is-this-mcp`。参见 [MCP 工具规范](docs/mcp.md)。

| 工具 | 用途 |
|---|---|
| wit_ask | 基于选定路径回答，可选排序、嵌入提供商和本地分词 |
| wit_context_preview | 无需调用模型即可检查上下文 |
| wit_list_providers | 列出已配置的提供商，不返回密钥值 |
| wit_list_models | 获取并缓存提供商的模型列表 |

`wit_ask` 参数示例：

```json
{"paths":["src","Cargo.toml"],"question":"解释项目架构","provider":"ollama","content_relevant":true}
```

stdio 的 stdout 仅承载 JSON-RPC，诊断信息进入 stderr。相对路径基于 MCP 服务所在机器的工作目录，而非远程客户端的文件系统。

## 配置、隐私与安全

- 配置优先级：`--config <FILE>` → `WIT_CONFIG_DIR/config.toml` → 平台配置目录（Windows：`%APPDATA%\LV24\WhatIsThis\config.toml`）。
- `.what-is-this.toml` 可收紧预算并调整现有提供商的允许字段，但不能修改端点/认证或放宽敏感文件与符号链接规则。
- 将密钥存入操作系统密钥库，或使用 `env:NAME` 引用；无密钥的回环端点使用 `none`。不要将实际密钥写入配置或提交到 Git 的自定义请求头。
- 所选文件的正文会发送至已配置的提供商。默认策略跳过疑似敏感路径、遵守忽略规则并限制上下文大小，但无法保证发现所有秘密。请检查预览，只选择可交给该提供商处理的数据。
- 无遥测、强制账户或持久化对话记录。显式提供商调用、服务发现、配置验证、模型刷新和签名发行版检查可能访问网络。
- 禁止跨源重定向；本地嵌入和分词模式拒绝代理与重定向。除非明确允许，否则禁止非回环 HTTP。不同操作系统上的 no-follow 文件访问保护有所差异，不能保证完全消除竞态。

```sh
what-is-this config path
what-is-this config show
what-is-this config get context.max_files
what-is-this config set context.max_files 500
what-is-this config validate
what-is-this providers list
what-is-this providers models ollama --refresh
what-is-this providers test ollama --chat
what-is-this doctor
```

## Windows 资源管理器与更新

```powershell
what-is-this open src/main.rs
what-is-this open --provider ollama src
what-is-this open --settings
what-is-this menu status
what-is-this menu install --dev --external-dir target\release
what-is-this menu uninstall
```

当前用户的注册表备用菜单无需管理员权限。Windows 11 顶层稀疏 MSIX 菜单为可选功能（开发时需要开发人员模式，或使用签名包）。参见 [Windows 菜单](docs/windows-menu.md)。GUI 压缩包并非 NSIS 安装程序。

```sh
what-is-this update --check
what-is-this update --yes
what-is-this update --rollback
what-is-this update --channel beta
```

更新器在暂存前验证发行清单的签名及软件包 SHA-256。桌面更新横幅通过独立 helper 安装更新并重新启动，保留旧版本用于回滚。CLI 更新可能因文件被占用而失败，桌面安装建议使用内置更新器。`WIT_NO_UPDATE=1` 或 `[update] check = false` 禁用自动检查，显式 update 命令仍可使用。Authenticode 和签名 MSIX 的发布/重新注册仍是独立的待完成事项。

## 构建与测试

需要固定版本 Rust 1.95、Node.js、pnpm 9.15.0；Windows 桌面构建还需要 Tauri/Windows SDK 工具链及 WebView2。

```sh
cargo build --release -p wit-cli -p wit-mcp
cargo install --path crates/wit-cli
pnpm install --frozen-lockfile
pnpm --filter what-is-this-desktop build
```

从源代码构建 Windows 桌面安装包：

```powershell
cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update
pnpm --filter what-is-this-desktop tauri build
```

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
pnpm --filter what-is-this-desktop lint
pnpm --filter what-is-this-desktop typecheck
pnpm --filter what-is-this-desktop test
```

无界面的 Linux 环境如果缺少 Tauri 系统依赖，可在 workspace Clippy/测试中排除桌面 crate。[验证报告](docs/wave5-validation.md) 记录实际 llama.cpp/Qwen 与 BGE-M3 冒烟测试、WebView2 原生 E2E 测试和针对性变异测试。使用 Windows 调试版桌面程序运行 `node scripts/capture_desktop_docs.mjs` 可重现截图（请先关闭其他应用实例）。

## 文档

- [CLI](docs/cli.md) — 命令、参数及退出码
- [MCP](docs/mcp.md) — 工具规范及集成
- [桌面](docs/desktop.md) — 界面、设置、隐私和更新
- [Windows 菜单](docs/windows-menu.md) — 集成和故障排查
- [架构](docs/architecture.md) — Rust crates 和数据流
- [发行签名](docs/release-signing.md) — 更新安全
- [验证报告](docs/wave5-validation.md) — 验证结果与剩余限制

## 许可证

[Apache-2.0](LICENSE-APACHE)。
