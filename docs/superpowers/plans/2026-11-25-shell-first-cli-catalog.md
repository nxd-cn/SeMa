# Shell-first CLI 启动 + Catalog 适配引擎 实施计划

- 日期：2026-11-25
- 分支：`feat/shell-first-cli-catalog`
- 状态：待评审
- 范围：Windows / macOS；共享逻辑优先，平台差异显式分支

## 1. 背景与问题

SeMa 当前对 AI CLI 的适配分两部分：

1. 启动：`cli_detect.rs` 用 `where` / `which` 探测，`spawn.rs` 直接拼 argv 启动二进制。
2. 能力：`resume/` 与 `artifacts/` 按 CLI 分别解析本地会话存储。

问题：

- GUI 启动时 PATH 偏窄，nvm / fnm / asdf / mise / Homebrew 等安装的 CLI 可能探测不到。
- 用户 shell 里的 alias / function（如 `alias agent='cursor-agent'`）无法被 `where` / `which` 发现。
- Windows 的 `.cmd` shim、PowerShell profile、cmd 与 PowerShell 的差异需要分别处理。
- 每新增一个 CLI，都要改 `CATALOG`、`resume`、`artifacts`、`trust_args`，适配成本高。
- 已适配 CLI 的存储格式变化后，必须发新版本才能修。

目标：把“启动”和“能力适配”拆成两层。启动改成 shell-first；能力改成 Catalog + 声明式 Adapter；Catalog 支持签名远程更新。

## 2. 目标与验收标准

每个 CLI 必须具备以下 5 项才算“完整支持”：

1. 启动：shell-first，支持 PATH / alias / 函数。
2. 续聊：`--continue` 或按 session id 续聊。
3. 会话：发现、绑定、`/clear` / `/new` 轮换跟随。
4. 产物：文档 + 链接。
5. 布局恢复：重启后 `cliSessionId` 与布局一致。

缺任一项则标注“部分支持”，UI 不显示对应入口（例如无产物就不显示产物图标，不能假装支持）。

## 3. 已锁定决策

- 启动层改为 shell-first。
- Windows 默认 shell 使用 `cmd`。
- macOS 使用 `$SHELL`（回退 `/bin/zsh`、`/bin/bash`）。
- 现有 7 个 CLI 全部保留完整能力，不降级。
- 新增市面已知 CLI，按 P0 / P1 / P2 分层适配。
- 支持用户自定义命令。
- 闭源且无本地存储的 CLI，接受“仅续聊、无产物”。
- Catalog 必须支持签名远程更新。

## 4. CLI 支持清单

清单放在 `cli-catalog.json`，代码不写死。

### P0：已支持，迁移到新引擎且零回归

| id | 名称 |
|----|------|
| `claude` | Claude Code |
| `cursor` | Cursor Agent |
| `opencode` | OpenCode |
| `kimi` | Kimi Code |
| `codex` | Codex |
| `gemini` | Gemini CLI |
| `pi` | Pi |
| `terminal` | 系统终端（不参与 CLI 适配） |

### P1：主流新增，需要完整适配

- Aider
- GitHub Copilot CLI
- Amp
- Goose
- Crush
- Qwen Code
- Cline
- Factory Droid
- OpenHands
- Amazon Q Developer CLI
- Kiro CLI
- Augment CLI

### P2：长尾，按实际需求适配

- Continue CLI
- Mistral Vibe
- iFlow CLI
- Qoder
- CodeBuddy
- Comate
- Lingma
- Trae Agent
- 其他社区 CLI

每个条目必须实测后写入：二进制名、续聊参数、存储路径 / 格式、产物提取方式。未实测的条目不得标记为完整支持。

## 5. 总体架构

```
launch 层    shell-first（cmd / PowerShell / zsh / bash）
adapter 层   Catalog spec + native hook
capability 层 前端按 capabilities 渲染 ↻ / 产物
```

- `AdapterKind::Native`：现有 Rust 模块，负责复杂格式（如 SQLite、私有 schema）。
- `AdapterKind::Spec`：声明式 JSON，覆盖大部分 CLI。
- 两者由统一注册表 `AdapterRegistry` 管理。
- 前端只认注册表输出的 `ToolInfo`，不直接判断 `cliId`。

## 6. 启动层：shell-first

### 6.1 数据结构

`cli_detect.rs` 的 `ToolInfo` 扩展：

```rust
pub struct ToolInfo {
    pub id: String,
    pub label: String,
    pub command: String,
    pub path: String,
    pub launch: LaunchSpec,
    pub capabilities: Capabilities,
}

pub struct LaunchSpec {
    pub kind: LaunchKind,        // Direct | Shell
    pub command: String,         // 实际命令，如 agent / cursor-agent
    pub args: Vec<String>,
    pub shell: Option<ShellKind>, // 可选覆盖默认 shell
}

pub struct Capabilities {
    pub resume: bool,
    pub resume_by_id: bool,
    pub session_binding: bool,
    pub artifacts: bool,
}
```

### 6.2 执行方式

| 平台 | 命令 |
|------|------|
| macOS / Linux | `"$SHELL" -lic '<cmd> <args>; exit'` |
| Windows cmd（默认） | `cmd /d /s /c "<cmd> <args>"` |
| Windows PowerShell（可选） | `powershell -NoLogo -Command "<cmd> <args>"` |

要点：

- 支持 alias / function 时不能使用 `exec`：`exec agent` 不会展开 alias，因为 `agent` 是 `exec` 的参数。
- POSIX `-lic`：`-l` 读登录 profile，`-i` 读 `.zshrc` / `.bashrc`，alias 才生效。
- PowerShell 不要加 `-NoProfile`，否则 profile 中的函数 / alias 不生效。
- cmd 的 `doskey` 宏在 `cmd /c` 非交互模式下不生效；Windows 上 alias 只对 PATH 上的 `.cmd` / `.bat` / `.exe` 可靠。要支持 PowerShell 函数必须显式选择 PowerShell。
- 命令末尾加 `; exit`（POSIX）或依赖 `/c`（Windows），确保 CLI 退出后 pane 关闭，不留下空 shell。
- 已知 CLI 若已解析到绝对路径，可用 `exec "<path>" <args>` 保持进程树干净；自定义 / alias 才走 shell 解析。两种模式由 `launch.mode` 区分。
- 兜底：shell 启动失败时回退现有 `spawn_target` 直启。
- 进程清理：Windows 需 `taskkill /T` 清理进程树；Unix 使用 `exec` 时无 wrapper，使用 `; exit` 时需按进程组 kill。

### 6.3 Terminal

`terminal` 保持现状：直接启 `cmd` / `$SHELL`，不注入命令，不参与续聊与产物。

## 7. Catalog 与 Adapter

### 7.1 Catalog 结构

```json
{
  "version": 2026112501,
  "minAppVersion": "0.1.0",
  "generatedAt": "2026-11-25T00:00:00Z",
  "clis": [
    {
      "id": "qwen",
      "label": "Qwen Code",
      "bin": { "command": "qwen", "args": [] },
      "trustArgs": ["--yolo"],
      "resume": {
        "continueArgs": ["--continue"],
        "idArgs": ["--resume", "{id}"]
      },
      "sessions": {
        "kind": "jsonl",
        "root": "{home}/.qwen/tmp/{cwdHash}",
        "id": "filenameStem",
        "time": "mtime",
        "textPath": "$.message.content"
      },
      "artifacts": { "enabled": true },
      "capabilities": {
        "resume": true,
        "resumeById": true,
        "sessionBinding": true,
        "artifacts": true
      }
    }
  ]
}
```

说明：

- `version` 使用日期 + 序号，必须单调递增。
- `minAppVersion` 用于阻止旧 App 使用新格式。
- `sessions.kind` 支持 `jsonl` / `json` / `text` / `sqlite` / `none`。
- `sessions.textPath` 使用简单 JSON path，不引入完整 JSONPath 引擎。
- `bin.command` 为简单可执行名；复杂命令（如 `go run ./cmd/agent`）只允许用户自定义命令使用，远程 catalog 禁止。

### 7.2 Adapter 类型

```rust
enum AdapterKind {
    Native(NativeAdapter), // 现有 resume/artifacts 模块
    Spec(SpecAdapter),     // 声明式适配
}
```

- P0 迁移策略：优先保留 `Native`，将可变参数（续聊 flag、路径、信任参数）逐步外置到 spec；复杂解析继续留在 Rust。
- P1 / P2：优先使用 `Spec`；只有 SQLite / 私有格式才写 `Native`。
- 通用 `sessions` 引擎负责：目录扫描、id 提取、mtime 排序、文本读取。
- 通用 `artifacts` 引擎复用现有 `artifacts/extract.rs`，输入为从会话中提取的文本。

### 7.3 自定义命令

Prefs 新增：

```json
{
  "launchMode": "shell",
  "defaultShell": "auto",
  "remoteCatalogEnabled": true,
  "customTools": [
    {
      "id": "cursor-agent",
      "label": "Cursor Agent",
      "command": "agent",
      "trustArgs": [],
      "continueArgs": ["--continue"],
      "idArgs": ["--resume", "{id}"]
    }
  ]
}
```

- 自定义命令默认 `capabilities.resume` 由 `continueArgs` / `idArgs` 是否存在决定。
- 默认无产物；如需产物，用户可提供 `sessions` 配置或等待 native adapter。
- 自定义命令允许 alias / 函数，但要提示 Windows cmd 的限制。

## 8. 远程 Catalog 更新

### 8.1 托管

- 固定 tag 的 GitHub Release：`catalog`。
- 资产：
  - `cli-catalog.json`
  - `cli-catalog.json.sig`
- 稳定 URL：

```
https://github.com/nxd-cn/SeMa/releases/download/catalog/cli-catalog.json
https://github.com/nxd-cn/SeMa/releases/download/catalog/cli-catalog.json.sig
```

- 更新时 `gh release upload catalog ... --clobber`，无需发 App 版本。

### 8.2 拉取流程

1. 加载内置 catalog（`include_str!`）。
2. 读取本地缓存，验签通过则叠加。
3. 首帧渲染后后台线程拉远程，超时 5 秒，绝不阻塞启动。
4. 先验签，再解析 JSON，再校验 schema / 版本 / 字段白名单。
5. 通过后原子写盘，更新内存注册表，向前端发 `catalog:updated`。
6. 失败静默回退缓存或内置，不弹窗。
7. 设置页提供“检查 CLI 适配更新”按钮和最后更新时间显示。

### 8.3 安全要求

远程 catalog 能定义命令和参数，属于可执行配置，必须：

- ed25519 签名强制校验，公钥内置 App，私钥只放 CI secret。
- HTTPS + 固定 URL，不提供用户可改 URL。
- 拒绝降级：本地记录 `highestVersion`，低于它的 catalog 一律丢弃。
- 字段白名单：
  - `bin.command` 只允许简单可执行名，禁止 `; | & $() > <` 等。
  - 路径只允许 `{home}` / `{cwdHash}` 模板，禁止 `..` 和越界绝对路径。
  - `resume` 参数只允许 `{id}` 占位符。
  - 限制 catalog 大小（如 512 KB）和条目数量。
- 回滚方式：发布更高版本撤回错误条目，不接受旧版本。

### 8.4 更新边界

| 可远程更新 | 不可远程更新 |
|-----------|-------------|
| 新增 CLI 的 bin / args / trust | 新增 Rust 专用解析器 |
| 续聊参数、路径模板 | 复杂 SQLite / 私有 schema 解析（除非定义受限 SQL 配置） |
| JSONL / JSON / 文本字段映射 | shell 启动逻辑 |
| 停用 / 修正某个 adapter | UI 结构 |

### 8.5 缓存与状态

存放在 Tauri app data：

- `catalog.cache.json`
- `catalog.cache.sig`
- `catalog.state.json`（ETag、highestVersion、lastCheck）

原子写入：先写临时文件再 rename。

### 8.6 CI 发布

新增 `.github/workflows/catalog.yml`：

1. 触发：`catalog/cli-catalog.json` 变更或手动。
2. 校验 schema。
3. 跑 catalog 校验单测。
4. 使用 secret `CATALOG_SIGNING_KEY` 签名。
5. `gh release upload catalog cli-catalog.json cli-catalog.json.sig --clobber`。

签名工具建议使用 Rust bin（复用 `ed25519-dalek`），避免额外 npm 依赖。

## 9. 前端改动

- `ToolInfo` 类型增加 `capabilities` 与 `launch`。
- ↻ 显示条件改为 `capabilities.resume`，不再按 `cliId` 硬编码。
- 产物图标显示条件改为 `capabilities.artifacts`。
- CLI 选择器增加“自定义命令”入口。
- 设置页增加：启动模式（shell / direct）、默认 shell（auto / cmd / powershell）、远程 catalog 开关、手动检查更新。
- 保持 `cliId` 稳定，`prefs.layout` 不需迁移。

## 10. 现有 7 个 CLI 迁移

原则：先包装，后替换，保证零回归。

1. 新增 `AdapterRegistry`，现有 `resume` / `artifacts` 作为 `Native` 接入。
2. `commands.rs` 通过 registry 获取 tool、resume 参数、产物入口。
3. 启动切到 shell-first，行为与原 `spawn_target` 对齐（Windows `.cmd`、`CREATE_NO_WINDOW`、Unix 直启）。
4. P0 的 resume / artifacts 单测保持不变，新增 shell 启动单测。
5. 全部 P0 验收通过后，再引入 spec 适配 P1。

## 11. 文件级改动清单

| 文件 | 改动 |
|------|------|
| `src-tauri/src/cli_detect.rs` | Catalog 加载、`LaunchSpec`、`Capabilities` |
| `src-tauri/src/spawn.rs` | `build_shell_launch`、三平台转义、回退 |
| `src-tauri/src/commands.rs` | 通过 registry 启动 / 续聊 / 产物；新增 catalog 命令 |
| `src-tauri/src/prefs.rs` | `launchMode`、`defaultShell`、`customTools`、`remoteCatalogEnabled` |
| `src-tauri/src/resume/*` | 保持 native；新增 spec 会话引擎 |
| `src-tauri/src/artifacts/*` | 保持 native；spec 产物复用 extract |
| `src-tauri/src/catalog/*` | 新增：spec、registry、remote、sign、validate |
| `src-tauri/Cargo.toml` | `reqwest`（rustls）、`ed25519-dalek`、`base64`、`semver` |
| `src/api/tui.ts` | 类型与新命令 |
| `src/store/types.ts` | `capabilities` 相关字段 |
| `src/App.tsx` | ↻ / 产物条件改为 capabilities |
| `src/components/*` | CLI 选择器自定义命令、设置页 |
| `.github/workflows/catalog.yml` | 新增签名发布流程 |
| `src-tauri/resources/cli-catalog.json` | 内置 catalog（或 `include_str!`） |

## 12. 路线图与工作量

| 阶段 | 内容 | 预估 |
|------|------|------|
| Phase 0 | Catalog loader、registry、capability 模型、shell-first 启动 | 1–2 周 |
| Phase 1 | P0 七个 CLI 迁移，零回归 | 1 周 |
| Phase 2 | P1 每个 CLI 实测 + spec adapter（每个 0.5–2 天） | 3–4 周 |
| Phase 3 | 自定义命令、设置页、健康检查 | 1 周 |
| Phase 4 | 远程 catalog（签名、缓存、CI） | 1 周 |
| Phase 5 | P2 长尾、双平台回归 | 持续 |

## 13. 测试与验收矩阵

每个 CLI 执行：

- Windows cmd 启动
- Windows PowerShell 启动（可选）
- macOS zsh / bash 启动
- alias / 函数启动
- `--continue` 续聊
- 按 id 续聊
- `/clear` / `/new` 后会话轮换跟随
- 产物文档 / 链接
- 布局恢复
- CLI 退出后 pane 关闭，无残留进程

单元测试：

- 三平台命令转义
- Catalog schema 校验
- 签名校验与降级拒绝
- 版本比较
- spec 会话扫描 / id 提取
- capabilities 渲染条件

## 14. 风险与缓解

| 风险 | 缓解 |
|------|------|
| shell wrapper 导致进程树不干净 | 已知 CLI 用绝对路径 + `exec`；Windows `taskkill /T` |
| alias 与 `exec` 互斥 | `launch.mode` 区分 direct / shell |
| cmd 不支持 PowerShell 函数 | 提供 `defaultShell` 选择，UI 提示 |
| shell rc 改变 PATH / 代理 / locale | 这是目的；保留 `TERM` / `COLORTERM` / `PYTHONUTF8` 注入 |
| 远程 catalog 被篡改 | ed25519 签名 + 字段白名单 + 禁降级 |
| 远程格式不兼容旧 App | `minAppVersion` 门禁 |
| CLI 存储格式变化 | catalog 远程更新路径 / 字段；复杂格式仍需发版 |
| P0 迁移回归 | Native 优先，逐项验收后再切 P1 |

## 15. 待确认与后续

- P1 清单是否需要在实施前再补实际在用的 CLI。
- 设置页放在现有更新区还是新增独立设置面板。
- 签名私钥的生成与保管流程。
- 远程 catalog 是否首版就启用，还是先内置 + 手动导入。

## 16. 当前实现进度

已完成（分支 `feat/shell-first-cli-catalog`）：

- `catalog/`：声明式 spec、能力推导、校验、native/spec 分发、通用会话扫描、签名远程拉取与缓存。
- `spawn.rs`：shell-first 启动；Windows `cmd` 默认 / PowerShell 可选；macOS `$SHELL`。启动命令走 shell 的命令模式（`cmd /c` / `$SHELL -ilc`），**命令行不回显**；**只传命令名，不使用 `where`/`which` 解析出的绝对路径**（例如 `opencode`，不是 `C:\...\opencode.cmd`）。
- `prefs`：`launchMode`、`defaultShell`、`customTools`、`remoteCatalogEnabled`。
- `commands`：`catalog_status` / `catalog_check_update`；session 创建 / ↻ / discover / follow / artifacts 走 registry。
- 前端：CLI 选择器支持自定义命令、会话目录、`--continue` / `--resume {id}`；按 capabilities 显示 ↻ 与产物；适配版本与检查更新入口。
- CI：`.github/workflows/catalog.yml`、`scripts/sign-catalog.mjs`、`scripts/validate-catalog.mjs`。
- P0 七个 CLI 保留 native 适配；P1 条目当前只保证“能启动”，续聊 / 产物等待逐项实测后通过远程 catalog 开启。

远程 catalog 发布：

- 固定 Release tag：`catalog`。
- App 拉取：
  - `https://github.com/nxd-cn/SeMa/releases/download/catalog/cli-catalog.json`
  - `https://github.com/nxd-cn/SeMa/releases/download/catalog/cli-catalog.json.sig`
- CI 需要 Repository secret `CATALOG_SIGNING_KEY`（ed25519 32 字节 seed 的 base64）。
- 本地签名 seed 已生成在 `.tauri/catalog.key`（gitignore；不要提交）。
- 公钥内置在 `src-tauri/src/catalog/sign.rs`，可用构建环境变量 `SEMA_CATALOG_PUBLIC_KEY` 覆盖。
- 本地签名：`CATALOG_SIGNING_KEY=$(cat .tauri/catalog.key) node scripts/sign-catalog.mjs src-tauri/resources/cli-catalog.json`。

## 17. 完成定义

- P0 七个 CLI 在 Windows / macOS 上五项能力全部通过。
- P1 清单全部实测并写入 catalog。
- 自定义命令可启动，支持 `--continue`。
- 远程 catalog 可签名发布、拉取、验签、回退。
- 无 CLI 时 UI 不出现虚假的 ↻ / 产物入口。
