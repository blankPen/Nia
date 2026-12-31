# Bot 定时任务

用户可以让 Bot（主会话）按一句话创建一个周期性任务：指定周期和要做什么，到点由引擎自动在独立会话里执行，完成后把结果以轻量提示回报到主会话。定时任务页（账户 → 定时任务）也能查看、停用、立即试运行和看运行历史。

## 能力边界

- **能做的**：固定间隔（1 分钟到 7 天）、每天/每周固定本地时间、一次性时间点；可选绑定一个项目（在该项目目录或 worktree 里跑）；任务说明里能写的只读检查、整理、汇总、生成报告等不需要用户批准的工作。
- **不能做的**：到点触发不是用户的新授权，也不会新建用户授权。执行中的代理不得合并 PR、审批/批准、取消或关闭工单、发布或打标签、改权限或账户设置，也不得调用需要用户原话授权的 Bot 工具；遇到需要人拍板的事，在结果里写「需要人：要决定什么、为什么」，由人自己处理。
- **回报方式**：结果以 `[定时任务回报]` 提示追加到 Bot 主会话（assistant 行、独立的 `bot-scheduled-result-<runId>` 消息 id，按运行幂等），界面画成紧凑提示标记，不是用户消息，也不会启动模型新一轮。只有 Bot 自己创建的任务有主会话回报；表单创建的任务只保留运行历史。

## 入口

- Bot 工具（原生前台与 MCP 都有）：`bot_schedule_create`、`bot_schedule_list`、`bot_schedule_update`、`bot_schedule_delete`、`bot_schedule_run`、`bot_schedule_runs`。写操作都要求 `request` 逐字引用本轮用户原话，由 `verified_turn` / `verify_quote` 核对；notice、心跳与定时任务回报轮次没有用户原话，不能授权写操作。心跳轮次不提供这些工具。
- RPC：`BotScheduleCreate` / `BotScheduleList` / `BotScheduleUpdate` / `BotScheduleDelete` / `BotScheduleRun` / `BotScheduleRuns`。只允许 Bot 主会话调用，且只能操作自己创建的任务（`scheduled_tasks.bot_id`）；人的表单仍走原有的 `CreateScheduledTask` 等 RPC。
- 代码：`crates/bot/src/store/scheduled.rs`（持久化与调度事实）、`crates/engine/src/bot/scheduled.rs`（tick、独立会话执行、watcher、结果提示）、`crates/engine/src/bot/scheduled_tools.rs`（Bot 侧操作与归属校验）。

## 触发与状态

- 引擎 supervisor 每轮 tick 从账本读到期且没有在途运行的任务（`due_scheduled_tasks`），先把下次时间推后一格再启动运行：启动失败或崩溃也不会在同一时刻反复空转；到期、在途、运行历史全部由 store 重建，没有第二份状态文件。
- 每次运行是一个独立的 chat（标题 `定时任务 · <名称>`），指令消息 id 以 `bot-scheduled-` 开头，在来源判定里属于引擎消息（无用户授权）；不复用主会话。
- 取消运行会中断它的会话并记为 `cancelled`，不发结果提示。
