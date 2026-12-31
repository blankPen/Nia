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
| 错误报告是否送达 | 沿原错误的追踪 ID 查 `feedback.pending` → `feedback.session_started` → `feedback.submitted` / `feedback.failed` |

## 自动反馈

自动反馈默认关闭，只对开启后的错误自动处理。开启后，错误先保存到本机待上报列表，引擎随后创建一个独立的 Nia 反馈会话（在 `scratch/feedback-<报告 ID>` 目录），加载内置 `feedback` skill。该 skill 只使用本机 `gh` CLI 的 issue 命令（`gh issue list` / `view` / `create` / `label list`）查重并提交 GitHub Issue；Nia 不直接调用 GitHub REST/GraphQL API、不向任何上报地址发送 HTTP 请求，也不读取或写入 GitHub token。`NIA_FEEDBACK_REPO` 可指定目标仓库（默认 `blankPen/Nia`），`NIA_FEEDBACK_GH` 可指定 `gh` 可执行文件。

外发只包含允许的诊断阶段、状态码、结果、相对时间、耗时和运行环境。消息原文、提示词、命令、工具输出、图片数据、路径及会话标识都不会被写入 GitHub Issue。待上报和已提交状态仍可在本机沿原链路查看，日志页面可为待上报记录打开对应的反馈会话。旧版待上报文件中不符合这一格式的记录不会被新版本读取或重发。

找不到本机 `gh`、没有可用智能体、反馈会话失败、超时或引擎关闭时，报告仍保留在待上报列表，可在日志页面点击「立即重试创建反馈会话」。反馈会话自身产生的错误不会再次触发反馈。成功提交后记录 `feedback.submitted` 并保存 Issue 链接。
