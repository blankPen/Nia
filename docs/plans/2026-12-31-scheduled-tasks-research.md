# 定时任务调研与落地（NIA-94）

日期：2026-12-31。看了 Orca、T3 Code、Mika（用户说的 mica）三家的定时任务实现，定下 Nia 这一期的做法。

## 三家怎么做的

### Orca（本机 `/Applications/Orca.app` 1.4.304，文档 `orca skills get orca-cli --reference automations`）

- **概念**：automation = 触发条件 + 一段 prompt + 选 provider + 每次运行落到哪。
- **触发**：hourly / daily / weekdays / weekly / 5 段 cron / RRULE，`--once --by` 一次性；还能带一条 `precheck` 命令，失败就记 `skipped_precheck` 跳过本次；`run now` 绕过 precheck。
- **落点**：每次运行可以新开 worktree、用已有 workspace、复用会话、或交给 Bot；Bot 自动化还有 `--runs-in new|chat|chat:<id>` 和 `--results-to`。
- **历史**：有 run 列表和 cancel-run。
- **存储**：Orca 本地（去中心化单机 app），未深挖 asar。

### T3 Code（`/Volumes/Data2/workspace/t3code`，`apps/server/src/scheduledTasks/ScheduledTaskService.ts` 2800+ 行）

- **触发**：`once` / `interval`（`everyMs`，有最小间隔）/ `fixed_time`（`timeOfDay` + `weekdays`）/ `webhook` 四类；通用 `Scheduler.ts` 每 5 秒 tick 一次注册式调度。
- **补跑**：`isMissedFixedTimeRun` 给 10 分钟宽限，错过的固定时刻会补跑；`currentFixedTimeSlot` 做槽位去重。
- **落点**：新 thread 每次 / 固定 thread 持续对话 / 固定 thread 每次新 session 三选一。
- **操作**：run now、pause/resume、enable、rotate webhook token、列 webhook deliveries。
- **webhook**：模板占位符、签名、过滤、去重、合并、离线缓冲——体量很大，单机桌面用不上。

### Mika（`/Volumes/Data2/workspace/Mika`，Kotlin/Android，`core/.../core/trigger/Triggers.kt` 等）

- **模型**：agent 工具 `schedule_task`（create/list/edit/pause/resume/delete/run_now/reschedule）；Plan/Trigger + TriggerWindow 状态机（Claimed/Dispatched/ActionDispatched/Delivered/Skipped/Failed/Unknown），`slotTaken` 防同槽位重复触发。
- **触发**：每日本地钟点 + weekdays + IANA 时区、`intervalMinutes`、一次性 `at`；还有 condition/notifyWhen/cooldown、`whenIdle`、执行窗口（deepseek_off_peak/custom）、失败连击阈值。
- **提醒类**：固定文本直接发通知，不走模型。

## 对比与取舍

| 维度 | Orca | T3 Code | Mika | Nia 这一期 |
| --- | --- | --- | --- | --- |
| 调度表达 | cron/RRULE/预设 | once/interval/fixed_time/webhook | 钟点/星期/间隔/一次性 | **间隔**（分钟/小时）与**每日时间 + 星期**，不引入 cron 解析 |
| 存储 | 本地 | 服务端 SQL | Room | `bots.sqlite3` 新增 `scheduled_tasks` + `scheduled_task_runs` |
| 一次运行落到哪 | worktree/已有 workspace/会话/Bot | 新 thread / 持续 thread / 新 session | 会话 | **每次运行独立新会话**（不复用主会话，避免把自动内容伪装成用户消息混进对话） |
| 项目绑定 | workspace/worktree | thread | 无项目概念 | 绑 Nia Space（spaceId + path 作 cwd），不绑则用共享临时目录 |
| 内容 | prompt + precheck | prompt | reminder 固定文本 / 模型动作 | 一段 LLM 自然语言；每次带固定头说明这是定时触发、无人值守 |
| 历史与状态 | run 历史、取消 | run 历史、取消 | TriggerWindow 状态机 | `scheduled_task_runs`（running/ok/failed/cancelled，summary/error、chatId、trigger、耗时），可打开对应会话、运行中可取消 |
| 失败 | precheck 跳过 | 记录 | failureStreak | 启动失败也记一条 failed run；watcher 在引擎重启后按 running run 重挂 |

没做的：cron/RRULE、补跑宽限（错过就下次 tick 再触发，after the fact `advance` 从当前时间重算）、每任务时区（按引擎所在机器本地时间）。

## 第二轮：按 T3 Code 「New task」表单一比一对齐

用户贴了 T3 Code 新建任务截图，要求字段与功能逐项补齐，不再只做「名称 + 项目 + 间隔/每天 + 提示词」：

| T3 字段 | Nia 实现 |
| --- | --- |
| Runs on（设备） | `deviceId` / `deviceName`；下拉来自 `sessions.devices`，换设备时重拉该设备的模型目录（`chat.catalog_on`）并按设备过滤项目。选本机时不落 `deviceId`（引擎视为本机）；选远端设备交给引擎的远程派发路径，换了设备会清空旧的 `chatId` 绑定 |
| Name | `name` |
| Destination | `threadMode`：`new_thread`（每次新会话）/ `continue`（同一会话延续上下文）/ `fresh_session`（同一会话、每次全新代理会话）；已绑定过会话且模式未改时提示沿用；模式、设备、项目、路径或 workspace 变了就清空 `chatId` |
| Project + Workspace 并排 | `projectSpaceId` + `workspace` 三种：`{kind:"worktree"}` 新建 worktree（默认）/ `{kind:"root"}` 用项目当前检出 / `{kind:"existingWorktree"}` 用指定检出目录（填 checkout 路径） |
| Base branch（From main (remote)） | 新建 worktree 时选择基础分支，下拉来自引擎 `ListBranches`（default 分支排前）；`startFromOrigin` 开关（默认开）对应「From {branch} (remote)」/「From {branch}」两种文案 |
| Checkout path | `existingWorktree.worktreePath`，仅选「Use a specific checkout」时出现且必填 |
| Prompt | `prompt`（多行）；切到 On webhook 且 prompt 为空时自动填 `处理这个 webhook 请求：\n{{body}}` |
| Model | `{harness, model}`，下拉按 harness 分组来自 `chat.catalog`；未记录模型的旧任务在 catalog 就绪后自动选默认模型 |
| Schedule：At a time | `{kind:"daily", time:"HH:MM", days:[0..6]}`，周一到周五默认选中，至少保留一天（最后一个不可取消） |
| Schedule：Once | `{kind:"once", runAt}`，`DatePicker` 默认下一个整点，`min` 钳到今天之前不可选 |
| Schedule：Every interval | `{kind:"interval", everyMinutes}`，默认 15，范围 1 分钟到 7 天 |
| Schedule：On webhook | `{kind:"webhook", endpointToken, maxDeliveryAgeMinutes?, filters, dedupe?, signature?}` + `ScheduledTask.webhook{path,url,hasSecret}` |
| webhook：URL + Copy / Rotate | 已有任务显示只读 URL、复制（`ui.clipboard.write`）、重置地址（前端生成新 `wh_…` token，保存后生效）；新任务显示「保存后会显示 Webhook 地址。」 |
| webhook：占位符说明 | Prompt 下方提示可用 `{{body.path}}` / `{{headers.name}}` / `{{query.name}}` / `{{body}}` / `{{request}}`，只有点名的内容会交给代理 |
| webhook：Skip requests older than N minutes | `maxDeliveryAgeMinutes`（1–1440，留空 = 不跳过） |
| webhook：Filters | `filters`（最多 16 条，Add filter / 删除）：path + op（equals / notEquals / in / startsWith / exists）+ value（`in` 用逗号分隔） |
| webhook：Duplicate request key | `dedupe.replayKey` 模板，7 天内同 key 只跑一次 |
| webhook：Coalesce key + window | `dedupe.coalesceKey` 与 `coalesceWindowSeconds`（10–3600，默认 120） |
| webhook：Require signature | `signature{header, prefix, encoding: hex|base64}` + 密钥（只进不出，`webhookSecret` 单独传；编辑时留空表示沿用旧密钥，`hasSecret` 仅回显布尔） |
| Enabled 开关 + 说明 | `enabled`：新建时随 Create 传，编辑时更新后再调 `SetScheduledTaskEnabled`（更新接口本身不改启停） |
| Cancel / Create task（编辑 Save task） | 表单底部按钮，提交中 busy 并锁住对话框（`hold`），失败在表单底部 Callout 显示中文错误 |

引擎侧配套：`crates/proto/src/bot.rs` 扩展 `ScheduleSpec`（once/webhook）、`ScheduledThreadMode`、`ScheduledWorkspace`、`ScheduledModelSelection`、`ScheduledTask` 新字段与校验（token 非空 ≤64 且 `[A-Za-z0-9_-]`、filters ≤16、窗口 10–3600 等）；`crates/bot/src/store/scheduled.rs` 新列与 `settle_webhook`（空 token 沿用旧值或生成新值，空密钥沿用旧密钥，签名无密钥报错）；`crates/engine/src/bot/scheduled.rs` 处理 threadMode（复用/新建/每次 fresh session chat）、workspace（root / existingWorktree 校验目录存在 / worktree 用 `repos.create_worktree_named`，远端设备上的 worktree 降级为项目当前检出并记录原因）、模型选择透传给会话创建；新增 `crates/engine/src/bot/scheduled_webhook.rs` 本地 HTTP 监听（`POST /api/hooks/scheduled-task/<token>`，默认 `127.0.0.1:<IPC 端口+1>`，可用 `NIA_WEBHOOK_BIND` / `NIA_WEBHOOK_PORT` / `NIA_WEBHOOK_PUBLIC_URL` 覆盖，端口被占时向上找最多 20 个）：校验 HMAC-SHA256 签名（`x-webhook-timestamp` 防重放）、时间戳新鲜度（`maxDeliveryAgeMinutes`）、filters、replay/coalesce 去重、渲染 prompt 模板（`{{body.path}}` 等，只把点名内容交给代理），触发 `trigger = "webhook"` 的运行。

已知限制（如实记录）：

- **Rotate 只在保存后生效**：界面先改本地 URL 与 token，未保存前引擎仍用旧 token 接收请求。
- **远程设备 + 新建 worktree**：引擎在远端设备上无法直接建本机 worktree，按项目当前检出运行，并在运行记录里写明原因。
- **非 git 项目**不能选「新建 worktree / 基础分支」，请选「Use the project checkout」；下拉里没有分支时仍需手填基础分支（保存会校验非空）。
- **webhook 监听只绑本机回环**：外部平台要触达需要前置反向代理或用 `NIA_WEBHOOK_PUBLIC_URL` 配置对外地址；离线缓冲、delivery 列表未做。
- 每任务时区仍按引擎所在机器本地时间；错过固定时刻不补跑。

## Nia 落地

- **协议**（`crates/proto/src/bot.rs`）：`ScheduleSpec`（`interval` / `daily`）、`ScheduledTask`、`ScheduledTaskRun`、`ScheduledRunStatus`；`ScheduleSpec::next_after` 在本地墙钟上找下一次。
- **存储**（`crates/bot/src/store/scheduled.rs`）：两张表，`scheduled_tasks` 与 `scheduled_task_runs`（外键级联删）；联查最新一次运行状态/摘要和运行次数；`due_scheduled_tasks` 只挑启用、到点且没有在跑的运行的任务。
- **调度与执行**（`crates/engine/src/bot/scheduled.rs`）：supervisor 30 秒 tick 调用 `scheduled::tick`，先把 `next_run_at` 往后推再启动运行（启动失败也不会原地空转）；运行沿用后台任务 `bot/tasks.rs` 的骨架：建独立 chat（绑定项目时 space_id + 项目路径作 cwd）→ 订阅会话 → 落 running run → 改名「定时任务 · {name}」→ 通过 `doc_host.queue_scheduled_task` 排队 prompt（消息 id 前缀 `bot-scheduled-`，注册为 internal，不授权工单派发，所以不会以用户消息混进任何 Bot 会话）→ watcher 等这一轮结束写结果并通知。手动「立即运行」不改下一次计划时间。引擎重启时 `restore_watchers` 重挂，宽限期过后仍未结束记失败。
- **RPC**（`crates/rpc`、`crates/engine/src/rpc.rs`）：`WatchScheduledTasks`（列表推送）、`List/Get/Create/Update/Delete/SetScheduledTaskEnabled/RunScheduledTask/ListScheduledTaskRuns/CancelScheduledTaskRun`。
- **桌面端 host**（`apps/zgx/src/bots.rs`）：转发以上方法，并把 `scheduled_tasks` 作为 shared 给界面。
- **界面**（`apps/zgx/ui/screens/scheduled`，`apps/zgx/ui/account/scheduled.luau`）：左侧面板新增「定时任务」入口（`/scheduled` 路由，在聊天页位置显示，Esc 返回）；页面左列是任务列表（名称、启用/暂停徽标、计划摘要 + 项目 + 输出位置 + 工作区、执行内容摘录、最近一次结果，操作为暂停/启用、立即运行、历史、编辑、删除），右列是选中任务的运行历史（执行内容全文、每次运行的状态/触发方式/耗时/摘要或错误、打开会话、运行中可取消）；新建/编辑是对话框表单，按 T3 Code「New task」布局：运行设备、名称、输出位置、项目 + 工作区并排、基础分支 + 从远端开始、检出目录、提示词、模型、执行计划四选一（定时 / 单次 / 按间隔 / Webhook 及其全部子项）、启用开关；删除有确认框；保存/删除/启动/复制/重置地址有 toast 反馈。
