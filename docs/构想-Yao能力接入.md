# 构想：subtrans 接入 Yao——能力注册，而不是再长一个节点

> 状态：**构想（未立项）** · 记录日期 2026-12-04
> 提出：用户 · 整理：助手
> 关联：`D:\Work\OpenCodeProject\Yao-Desktop\docs\构想-家庭节点与中心大脑.md`、
> `D:\Work\OpenCodeProject\Yao-Desktop\docs\构想-万物节点与能力网络.md`、
> `D:\Work\OpenCodeProject\Yao-Android\TASK-mobile-app.md` §1.3
> 一句话结论：**subtrans 不需要"加入 Yao 节点"，它需要"把能力注册到 Yao 节点"。用现有 resident MCP 连接器把 `subtrans-player.exe --mcp` 挂上去，Android App 就能遥控桌面播放器；不要为了接 Yao 再编一个 Go 节点进播放器。**
>
> **当前边界（2026-12-05）**：本文仍是未实施的未来构想，不是当前手机/局域网工作台说明。
> 当前唯一界面是本机 Rust 播放器，受支持的 Python 启动方式只监听 `127.0.0.1`；不存在网页远程入口。
> 下文手机场景必须经由未来的 Yao 授权中继，不代表已实现或已验证，也不能据此直接访问桌面 8765 端口。

---

## 1. 结论

subtrans 已经具备接入 Yao 的最关键条件：**能力表 + 三种控制出口**。

- `--describe`：打印 JSON 能力清单（31 条命令的唯一事实源）；
- `--control stdio`：NDJSON 一行一条命令；
- `--mcp`：标准 MCP stdio 服务；
- `--no-window`：无窗口运行，只做控制与查询（视频播放仍需窗口）。

Yao Core 的 `node/svcconn` 已经有 **resident MCP 适配器**（`transport:"mcp"`），
一个外置连接器只保留一个常驻进程，首次调用 initialize，之后复用同一会话。
所以最轻的接法是：

```text
subtrans-player.exe --mcp
        ↑ 常驻 MCP stdio
Yao 节点 svcconn 外置连接器
        ↑ Yao 会话 / svc 方法面
Android App（或任何获准节点）
```

不需要把 Yao Core 编进 subtrans，不需要改 Rust 播放器的 31 条命令，也不需要给播放器再发一张独立的节点卡。

---

## 2. 为什么不要"每个应用自带一个节点"

subtrans 是 Rust + Python 两条栈（网页/Electron 已删除）；Yao Core 是 Go。把节点硬塞进 subtrans 会带来：

- 双节点、双端口、双身份：用户不知道哪张卡代表播放器；
- 升级不同步：播放器发版要跟着重编 Go 节点；
- 权限面膨胀：播放器进程本来不该持有网络身份与转发能力；
- 生命周期冲突：播放器退出、Python 后端回收、MCP 常驻进程谁管谁。

更合理的形态是《万物节点与能力网络》里已经写过的：

> **设备一个节点 + 应用注册能力**，不是"每个 App 一个节点"。

subtrans 是能力包，Yao 节点是地基。

---

## 3. 两种部署形态

| 形态 | 做法 | 适合 | 代价 |
|---|---|---|---|
| **能力包模式（推荐）** | 桌面已跑 Yao 节点；在 `.connectors.json` 里注册 `subtrans-player.exe --mcp` | 已装 Yao-Desktop 的机器 | 需要 Yao 节点常驻 |
| **Sidecar 模式** | subtrans 旁边跑一个 `yaod all`，注册同一个连接器 | 只想装 subtrans 的机器 | 多一个后台进程、多一个端口 |

两种形态共用同一份能力映射，不维护两套协议。

---

## 4. 手机能做什么

先做"遥控器"，不做"手机播放器"：

- “在桌面播放最近那个任务” → `list_jobs` + `load_media`
- “暂停 / 继续” → `pause` / `play`
- “跳到 12 分 30 秒” → `seek`
- “音量小一点 / 1.5 倍速 / 静音” → `set_volume` / `set_speed` / `set_mute`
- “把这部片转录一下 / 翻译成中文” → `job_start` / `job_translate`
- “字幕偏移 +0.3 秒 / 导出双语 ASS” → `job_offset` / `job_export`
- “现在放到哪了、字幕对到哪句” → `state` / `job_info`

这条路径不需要手机装播放器，也不需要把视频字节拉到手机；桌面 subtrans 本身就是播放器与工作台。

---

## 5. 数据流

### 5.1 控制流

```text
手机聊天/按钮
  → 手机本机 Yao 面板 /api/svc/call
  → Yao 会话（加密、按 node_id 钉死）
  → 桌面 Yao 节点
  → svcconn（resident MCP）
  → subtrans-player.exe --mcp
  → 播放器 / 工作台
  → 结果按原路返回
```

全程不走公网端口、不做端口映射；授权沿用 Yao 的卡/白名单/限流。

### 5.2 长任务

`svc` 方法面有 3 秒硬预算，连接器默认 `timeout_ms=4000`。所以：

- `job_start` / `job_translate` 必须**立刻返回 job_id**，不能等整段转录/翻译跑完；
- 手机用 `job_info` / `job_segments` 轮询进度；
- 不要把 SSE 视频流或长任务结果塞进一次 `svc` 响应。

---

## 6. 命令分级：31 条不能原样全暴露

subtrans 的 `load_media` 能打开任意路径，`quit` 能关播放器，`job_export` 能写文件。
这些命令对网络开放必须分级，沿用 Yao 工具面的 safe / gated 纪律。

| 级别 | 命令 | 策略 |
|---|---|---|
| **safe** | `describe` `state` `play` `pause` `toggle` `seek` `set_volume` `set_speed` `set_mute` `fullscreen` `list_jobs` `job_info` `job_segments` | 可自动执行；仍限流、审计 |
| **gated** | `load_media` `job_start` `job_translate` `job_export` `job_save` `job_offset` `job_cancel` `job_resume` `quit` | 默认桌面确认；手机远程批准需显式开"离开模式" |
| **forbidden（远端）** | 任意路径读取/写入、任意 shell、任意 URL、删除/覆盖类操作 | 永不暴露给远端 |

`load_media` 即使 gated 也要有**媒体根目录白名单**：只允许用户预先授权的目录（例如 `D:\Media`、subtrans 的 `work/`），
不接受模型随手给的绝对路径，防路径穿越与隐私文件读取。

---

## 7. 与 A 方案（手机内播放）的关系

两条路不冲突：

| 路径 | 谁播放 | 手机装播放器 | 用途 |
|---|---|---|---|
| **B：遥控桌面** | 桌面 subtrans | 不需要 | 大屏、字幕工作台、转录/翻译 |
| **A：手机内播放** | Yao App 内 Media3 | 不需要第三方 App | 躺床上看、外出看 |

B 是第一步：最轻、最快验证 Yao 的"能力注册"。

A 需要额外补三件事：

1. 媒体消息类型（`kind:"media"` + 消息落盘元数据）；
2. 本机面板的 Range 流式出口（现有 `/api/svc/fetch` 的 32KB base64 窗口不适合视频）；
3. Yao App 内 Media3 播放页。

subtrans 的 `/api/media/{job_id}` 已经支持 HTTP Range，可以作为 A 方案的服务端素材源；
但要把"本地 HTTP Range"接到 Yao 数据面，还需要一个桥接层，不能假设手机能直连桌面 8765。

---

## 8. Android App 侧缺口

当前 Android App 只有聊天与本地 Agent 工具循环，还没有"调用远端 svc"的入口。

要做自然语言控制，至少补一个：

- **`remote_svc` Agent 工具**：参数 `node_id` / `service` / `method` / `args`，走本机面板 `/api/svc/call`；
- 或者先做**显式按钮**：播放/暂停/跳转/音量，不走模型，先验证链路。

推荐先按钮、后 Agent。按钮能证明"网络 + 授权 + 播放器"三件事，模型接入是第二步。

---

## 9. M0 试点：只做 5 条命令

不要一上来接 31 条。先做一个可验收的小闭环：

1. 注册连接器：`subtrans-player.exe --mcp`，只映射 5 条：
   `state`、`play`、`pause`、`seek`、`load_media`。
2. `load_media` 限定在 subtrans 最近任务或白名单媒体根目录。
3. 手机端加一个"我的桌面播放器"入口，四个按钮 + 一个"打开最近任务"。
4. 同局域网实测：手机 → Yao → 桌面 subtrans，播放/暂停/跳转各成功一次。
5. 跨网再测一次（走 Yao 会话/中继），确认不是靠局域网 HTTP。
6. 记录延迟、失败码、审计日志。

验收判据：

- 手机不装播放器，能控制桌面播放；
- `load_media` 越权路径被拒；
- 桌面未运行时，手机收到明确 `E_UNAVAILABLE`，不是转圈；
- 长任务（转录）不超时，能拿 job_id 轮询；
- 所有 gated 操作有桌面确认或显式"离开模式"记录。

---

## 10. 风险与开放问题

| 风险 | 对策 |
|---|---|
| MCP 常驻进程与手动打开的播放器抢窗口/抢引擎 | 约定单实例；MCP 进程就是播放器窗口；重复启动检测 |
| Python 后端没跑，`job_*` 命令失败（MCP/无窗口模式不会自动拉起后端） | 连接器健康探测；先启动普通播放器或独立后端，失败返回 `E_UNAVAILABLE`，不假装在线 |
| `--mcp` 无窗口时不能出画面 | 视频播放用正常窗口；`--no-window` 只用于查询/音频/无头场景 |
| 31 条命令权限过宽 | 只映射白名单方法；gated 确认；路径根目录限制 |
| 3 秒 svc 预算 | 长任务异步化，job_id + 轮询 |
| 跨网可达性 | 与 A10 同一个问题；走 Yao 会话/中继，不假设桌面有公网入站 |
| 播放器版本升级导致命令漂移 | 连接器钉版本；`--describe` 做启动校验，缺命令就报错不降级 |
| 版权/隐私 | 只播放用户自己的媒体；不解析盗链；不把媒体公开给未授权节点 |

开放问题：

1. subtrans 的 MCP 进程应该由 Yao 节点托管，还是由 subtrans 自己启动、Yao 只连接？
2. 一个桌面同时有 Yao-Desktop 节点和 subtrans sidecar，能力挂哪个节点？
3. 手机端"我的桌面播放器"是聊天里的媒体卡，还是独立页面？
4. 远程确认放桌面还是手机？离开模式的最小权限集是什么？
5. A 方案的媒体桥接走 `site://` 还是新开 `/api/svc/stream`？
6. 多用户家庭下，播放器能力按人授权还是按设备授权？

---

## 11. 一句话

**subtrans 不该再长一个节点；它该把 31 条能力里适合远程的那部分，注册到已有的 Yao 节点上。手机先当遥控器，桌面继续当播放器和工作台；等这条链路稳了，再谈手机内播放。**
