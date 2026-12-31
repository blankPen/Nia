# 活动日志与故障排查

在 Nia 桌面端打开「设置 → 通用 → 查看日志」，浏览器会连接当前设备的本地引擎。不需要登录网页，也不会把浏览日志的行为同步给其他设备。查看地址包含临时访问凭据，不要分享。原始记录按天写到 Nia 数据目录的 `logs/activity/`，保留约两周。

## 怎样定位问题

1. 打开「仅错误」，或搜索 `520`、`image.`、Bot 名下的工单 ID。
2. 展开相关日志，点击「只看此链路」；如果当前只显示错误，关掉「仅错误」就能看到之前成功的步骤。
3. 同一条飞书消息的路由、会话、工具、工单派发、执行状态和投递重试可沿同一个追踪 ID 查看。分支工单用 `ticket` 区分，执行尝试用 `attemptKey` 区分。心跳巡检也可从入队跟到回合、结果提交和渠道投递；未执行的决策记录为 `heartbeat.skipped`。旧版本写入的日志不回填追踪 ID。
4. 图片排查先看 `image.requested` 和 `image.provider_*`，再看 `image.import_*`、`image.published`。最后一项表示图片进入会话事件流，不代表浏览器或桌面端已经绘制成功。

`QueryActivityLogs` 在本机受信任连接上可查询所有本机日志。通过 Nia 为当前会话签发的凭据访问 `query_logs` 时，代理只能读取自己会话的日志；旧式共享代理令牌不能读取诊断日志。可用 `action: "image"` 或 `trace`、`order: "asc"` 排查。不记录逐次按键、滚动、底层轮询以及流式文本的每个增量；外部代理没有报告的供应商内部步骤也不可见。

## 常用排查入口

| 问题 | 先查这些事件 |
| --- | --- |
| 用户已发送，但没有开始执行 | `rpc.QueueMessage` / `rpc.QueueCommand` → `queue.accepted` → `queue.processed` / `queue.failed` 或 `command.resolved` |
| 飞书收到消息，但没有回复 | `channel.inbound` → `channel.routed` / `channel.route_failed` → `turn.*` / `tool.*` → `channel.reply` → `outbox.delivered` / `outbox.retry` / `outbox.parked` / `outbox.failed` |
| 工单迟迟没有执行 | 搜工单 ID，再查 `dispatch.*`、`worker.*` 和 `lease.*`；查看工单和尝试标识，避免把重跑误认成同一次执行 |
| 图片没生成或生成后不显示 | `image.requested` → `image.provider_*` / `image.cancelled` / `image.incomplete` → `image.import_*` → `image.published` |
| 错误报告是否送达 | 沿原错误的追踪 ID 查 `feedback.pending` → `feedback.report_started` → `feedback.submitted`（未提交时留下 `feedback.pending` 及原因） |

## 自动反馈

自动反馈默认关闭，只上报 App 应用自身的错误（引擎 panic、RPC 失败、队列/派发/调度/租约/心跳/渠道/图片导入等引擎侧失败）。用户会话里的工具调用、智能体回合失败（`tool.call`、`tool.result`、`turn.error`、`turn.failed`）和图片生成失败属于会话输出，仍只记在本机活动日志里，不会进入待上报列表，也不会上报到 GitHub。

开启后，后台定时任务按可配置的低频间隔（默认 30 分钟；设置项 `scanIntervalSecs` 或 `NIA_FEEDBACK_SCAN_INTERVAL_SECS` 可覆盖，范围 1 秒至 7 天）增量扫描活动日志，把新错误保存到本机待上报列表并去重，随后在后台直接调用可用的智能体，在 `scratch/feedback-<报告 ID>` 目录里加载内置 `feedback` skill 提交报告。这是一次独立的后台运行，不创建 Nia 会话，因此不会出现在会话列表里。该 skill 只使用本机 `gh` CLI 的 issue 命令（`gh issue list` / `view` / `create` / `label list`）查重并提交 GitHub Issue；Nia 不直接调用 GitHub REST/GraphQL API、不向任何上报地址发送 HTTP 请求，也不读取或写入 GitHub token。`NIA_FEEDBACK_REPO` 可指定目标仓库（默认 `blankPen/Nia`），`NIA_FEEDBACK_GH` 可指定 `gh` 可执行文件。

每份报告整理成可读的 Issue：标题是「摘要 + 错误首行 + 状态码」，正文包含错误摘要、脱敏后的错误信息（含 panic 位置与堆栈）、按顺序排列的诊断步骤、运行环境，以及用于查重的错误指纹 `nia-fp-<hash>`。外发只包含这些诊断字段；消息原文、提示词、命令、工具输出、图片数据、路径、凭据及会话标识都不会被写入 GitHub Issue。待上报和已提交状态仍可在本机沿原链路查看。旧版待上报文件中不符合这一格式的记录不会被新版本读取或重发。

找不到本机 `gh`、没有可用智能体、后台运行失败、超时或引擎关闭时，报告仍保留在待上报列表，可在日志页面点击「立即重试提交」。后台运行自身产生的错误不会再次触发反馈。成功提交后记录 `feedback.submitted` 并保存 Issue 链接。

用户也可以在会话里发送 `/feedback <说明>`：引擎结合用户描述匹配最近 24 小时的活动日志生成一份手动报告并交给同一个后台智能体分析；即使自动反馈开关关闭也会处理，且只支持本地会话。
