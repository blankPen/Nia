# Nia Bot 历史遗留无效代码审计（只读）

审计基线：`main`（HEAD `4c764176`，版本 3.16.0），工作目录 `worktrees/nia/tk-1-audit-dead-bot-code`。
范围：`crates/bot`（模型/存储 crate）、`crates/engine/src/bot`（引擎侧 Bot 逻辑与编排）、`crates/mcp/src/tools.rs`（Bot 工具）、`crates/rpc/src/lib.rs` 与 `crates/engine/src/rpc.rs`（Bot RPC）、`crates/doc/src/registry/bots.rs`、`apps/zgx/src/bots.rs` + `apps/zgx/ui/screens/bots/*`（界面）。
方法：全库 `grep`（含 `.luau`）+ 对 `crates/bot/src/*.rs`、`crates/engine/src/bot/*.rs` 的所有 `pub` 项做「外部文件引用数=0 且仅自带测试引用」脚本扫描，再逐条人工复核；对每个候选都单独检索了引用点、注册表、路由、导出。未修改任何业务代码。

## 一、问题概述

- 共确认 **23 处**无任何运行时调用方的代码（17 个函数/类型/常量 + 1 个完整模块（`stage.rs`）+ 1 个完整模块（`project.rs`）+ 2 个「只有已废弃 RPC 才够得着」的 store 方法），另有 **8 个已实现但全仓无调用方的本地 RPC 入口**，以及 **2 个「配置项存得下、界面能改、但运行时从不生效」的策略字段**。
- 成因清晰，都是历史迭代遗留：
  1. 旧状态机（`TicketStage`/`StageFacts`）被扁平 `TicketStatus`（todo/running/waiting/done/cancelled）取代后，模块与 re-export 仍在（`crates/bot/src/stage.rs`、`lib.rs:34`）。
  2. 旧「项目匹配/允许」模型（`ProjectCandidate`/`ProjectResolution`/`resolve`/`find_binding`/`project_allows`）被 `Bot.projects` 列表 + 调度器逻辑取代后，`project.rs` 整模块留着（`lib.rs:50` 仍在 re-export）。
  3. 早期相位（一期规划）里写下的 REST/RPC 管理入口（频道绑定、记忆候选审阅/编辑/接受、投递事件注入）在界面里没有落地，但处理器和常量都在；对应的 store 辅助方法因此成了传递死代码。
  4. 草稿/中间类型（`TicketDraft`、`Timestamps`、`DeliveryReceipt`、`LEDGER_FILE`）与若干便利方法（`summary_line`、`has_room`、`folder_preview`、`persona_summary`、`dispatch_ticket`）在重构中失去了最后一个调用方。
  5. 两个策略字段在界面上可编辑、会持久化、会序列化，但没有任何执行逻辑读取它们做限制判断。
- 没有发现：旧工具名别名残留（`ticket_*` 不带 `bot_` 前缀、`memory_recall`、`project_list`、`memory_remember` 都不存在）、feature flag / 版本判断屏蔽的分支、`#[deprecated]`、`#[allow(dead_code)]`、`todo!()`/`unimplemented!()` 占位、Bot 的 CLI 子命令（`crates/cli` 里根本没有 bot 命令）。

## 二、逐条清单（按置信度排序）

### A. 高置信度：整模块 / 独立的纯死代码（可直接删除）

| # | 位置 | 内容 | 检索证据 | 置信度 | 处置建议 | 删除前需确认的风险 |
|---|---|---|---|---|---|---|
| 1 | `crates/bot/src/stage.rs:8,22,32` | 整模块：`TicketStage`、`StageFacts`、`derive()` | `TicketStage` 全仓只在 `stage.rs` 自身与 `crates/bot/src/lib.rs:34` 的 `pub use stage::{StageFacts, TicketStage};` 出现；engine、RPC、桌面、UI 中 0 引用；`StageFacts` 同理 | 高 | 删除整个 `crates/bot/src/stage.rs` 及 `lib.rs:34` 的 re-export | 确认没有仓库外 crate 依赖 `nia-bot` 的这两个导出（workspace 内无外部使用者）；被扁平 `TicketStatus` 取代 |
| 2 | `crates/bot/src/project.rs:12,39,27,59,67,74,102,145` | 整模块：`ProjectCandidate`、`ProjectResolution`、`describe`/`binding`/`is_settled`、`find_binding`、`resolve`、`project_allows` | `ProjectCandidate`/`ProjectResolution` 仅在 `crates/bot/src/lib.rs:50` re-export；`find_binding` 只被同文件的 `resolve` 调用（0 外部）；`project_allows` 只被 `project.rs:233,234` 的自带测试调用；engine/桌面/UI 0 引用 | 高 | 删除整个 `crates/bot/src/project.rs` 及 `lib.rs:50` 的 re-export | `project_allows` 是 `ProjectBinding.max_concurrent` 唯一的读取者（见 F 项）——删除它等于确认该字段永远不生效，需产品确认是否打算实现项目级并发上限；同样确认没有外部 crate 依赖这两个导出 |
| 3 | `crates/bot/src/model.rs:19` | `struct TicketDraft` | 全仓仅此一处定义，0 引用（无构造、无字段访问） | 高 | 删除 | 极低；确认没有外部 crate 引用 |
| 4 | `crates/bot/src/model.rs:87` | `struct Timestamps` | 全仓仅此一处定义；`crates/doc/src/workspace.rs:24` 是无关注释里出现的同一个词 | 高 | 删除 | 极低 |
| 5 | `crates/bot/src/channel.rs:198` | `struct DeliveryReceipt` | 除定义外只有 `crates/bot/src/lib.rs:30` 的 re-export；engine/桌面 0 引用 | 高 | 删除该类型及 `lib.rs:30` 的导出名 | 确认无外部 crate 依赖该导出 |
| 6 | `crates/bot/src/store.rs:26` | `const LEDGER_FILE = "bots.sqlite3"` | 除定义外只有 `crates/bot/src/lib.rs:55` 的 re-export；全仓 0 使用 | 高 | 删除常量及 `lib.rs:55` 的导出 | 确认无外部 crate 依赖 |
| 7 | `crates/bot/src/files.rs:36` | `const MAX_MEMORY_TOPICS: usize = 100` | 全仓仅此一处定义，0 引用（`remember_in_topic` 并没有用它来限量） | 高 | 删除；若本意是限制主题数，那是缺失的校验，应另立任务 | 低；如果其实是漏了执行，删除反而掩盖问题，建议先在提交说明里说明 |
| 8 | `crates/bot/src/store.rs:320` | `BotStore::set_paused(&self, bot_id, paused)` | 全仓 0 调用方（RPC 更新 Bot 走的是 `save_bot`/upsert，没有用这个方法） | 高 | 删除 | 低 |
| 9 | `crates/bot/src/store.rs:1524` | `BotStore::delete_channel_binding(&self, binding_id)` | 全仓 0 调用方；`DELETE_BOT_CHANNEL` 处理器实际调用的是 `set_channel_binding_enabled(&binding_id, false)`（只禁用不删除） | 高 | 删除 | 若产品希望「删除频道绑定」真正删行，应改处理器而不是保留此方法；需确认 |
| 10 | `crates/bot/src/model.rs:75` | `NewTicket::summary_line(&self)` | 仅 `crates/bot/src/model.rs:116` 的自带测试调用，无外部调用方（`NewTicket` 本身在用） | 高 | 删除方法及对应测试；或若它本就是「工单一行摘要」的实现被别处内联了，可保留并接入 | 低 |
| 11 | `crates/bot/src/state.rs:172` | `waits_on_a_person(need: &Need) -> bool` | 仅 `crates/bot/src/state.rs:293-297` 自带测试；无外部调用 | 高 | 删除方法及测试 | 低 |
| 12 | `crates/bot/src/state.rs:50` | `TicketAction::kind(&self) -> &'static str` | 全仓对 `TicketAction` 的 `.kind()` 调用为 0（仓内其它 `.kind()` 都是 `std::io::ErrorKind::kind()` 与 `adapter.kind()`） | 高 | 删除 | 低 |
| 13 | `crates/bot/src/files.rs:408` | `BotFiles::memory_summary(&self, limit)` | 仅 `crates/bot/src/files.rs:836` 自带测试调用 | 高 | 删除方法及测试 | 低 |
| 14 | `crates/bot/src/files.rs:421` | `BotFiles::read_topic(&self, topic)` | 仅 `crates/bot/src/files.rs:767` 自带测试调用 | 高 | 删除方法及测试 | 低 |
| 15 | `crates/bot/src/store.rs:474` | `BotStore::next_todo(&self, bot_id)` | 仅 `crates/bot/src/store.rs:2686,2694` 自带测试调用；调度器取待办走的是 `claim_` 系列 | 高 | 删除方法及测试 | 低 |
| 16 | `crates/bot/src/store.rs:1350` | `BotStore::ticket_for_worker_chat(&self, chat_id)` | 仅 `crates/bot/src/store.rs:2676` 自带测试调用 | 高 | 删除方法及测试 | 低 |
| 17 | `crates/engine/src/bot/channel_host.rs:73` | `claim_event(store, event)` | 全仓 0 调用方（是对 `store.claim_inbound_event` 的薄封装） | 高 | 删除 | 低 |
| 18 | `crates/engine/src/bot/dispatch.rs:42` | `dispatch_ticket(deps, ticket_id)` | 全仓 0 调用方；已被同文件/调度路径里的 `dispatch_ticket_for` 取代 | 高 | 删除 | 低 |
| 19 | `crates/engine/src/bot/host.rs:192` | `folder_preview(deps, name)` | 全仓 0 调用方；函数体内还残留一句无效的 `let _ = folder_slug(name);` | 高 | 删除 | 低 |
| 20 | `crates/engine/src/bot/prompt.rs:86` | `persona_summary(bot, files)` | 全仓 0 调用方（prompt 组装另有实现） | 高 | 删除 | 低 |
| 21 | `crates/engine/src/bot/scheduler.rs:113` | `has_room(deps, bot)` | 全仓 0 调用方；调度循环把「`bot.paused` 跳过、`running_count` 与 `cap` 比较」内联写了 | 高 | 删除 | 低 |

### B. 中置信度：已实现的本地 RPC 入口，但全仓无任何调用方

这些是「已注册、可被任意本地 RPC 客户端调用」的公开 API 面，但仓内（UI/MCP/测试/桌面桥接/其它引擎代码）找不到任何调用方。不能断言是垃圾，更可能是「为将来管理界面预留的入口」。

| # | 位置 | 内容 | 检索证据 | 置信度 | 处置建议 | 删除前需确认的风险 |
|---|---|---|---|---|---|---|
| 22 | `crates/engine/src/rpc.rs:5346`（常量 `crates/rpc/src/lib.rs:233`） | `UpsertBotChannel` | 常量名与 camelCase 字符串 `"UpsertBotChannel"` 全仓只命中常量定义、`crates/rpc/src/lib.rs:819-829` 的 local_only 列表、引擎处理器三处；无 UI/MCP/测试调用 | 中 | 先废弃（标注 deprecated 或移入实验/规划分支）；确认无外部自动化脚本调用后再删 | 本地 RPC 是活协议面，外部客户端/脚本可能在工作；仅见规划文档 `docs/plans/2026-12-21-bot-orchestration-execution-plan.md:191,195` 提到「RPC 管理入口」 |
| 23 | `crates/engine/src/rpc.rs:5369`（常量 `lib.rs:234`） | `ListBotChannels` | 同上，0 调用方 | 中 | 同上 | 同上 |
| 24 | `crates/engine/src/rpc.rs:5377`（常量 `lib.rs:235`） | `DeleteBotChannel` | 同上，0 调用方 | 中 | 同上 | 同上 |
| 25 | `crates/engine/src/rpc.rs:5397`（常量 `lib.rs:236`） | `ReviewBotMemory` | 同上，0 调用方 | 中 | 同上；注意它内部调用的 `store.memory_candidate_belongs_to_bot` 也只是一条只被它调用的链路 | 同上 |
| 26 | `crates/engine/src/rpc.rs:5444`（常量 `lib.rs:237`） | `EditBotMemoryCandidate` | 同上，0 调用方 | 中 | 同上 | 同上 |
| 27 | `crates/engine/src/rpc.rs:5458`（常量 `lib.rs:238`） | `AcceptBotMemoryCandidate` | 同上，0 调用方（注意 `accept_candidate` 本身仍被自动接受路径 `crates/engine/src/bot/memory.rs:31` 使用，删 RPC 时不要动函数） | 中 | 同上 | 同上 |
| 28 | `crates/engine/src/rpc.rs:5470`（常量 `lib.rs:239`） | `BotDeliveryEvent` | 同上，0 调用方；它调的 `reconcile::apply_delivery_event` 仍被 `crates/engine/src/bot/supervisor.rs:84` 调用，**只删 RPC，不删 reconcile** | 中 | 同上 | 同上 |
| 29 | `crates/engine/src/rpc.rs:5510,5516`（常量 `lib.rs:223`） | `CloseTicket` | 唯一调用方是测试 `crates/engine/tests/bot_result.rs:296`（`.call("CloseTicket", ...)`）；另在桌面白名单 `apps/zgx/src/bots.rs:49`；UI/MCP 均无调用 | 中 | 先确认「人工关闭工单」是否计划在界面落地：若是则保留；若否，把测试改为直接调 store `complete_ticket` 后删除 RPC | 它覆盖「人工完成需走审批/复核」的策略分支，删除前确认其它路径（`UpdateTicket` 注明只是 agent 路径）仍能覆盖人工关单场景 |

连带死代码（只被上面 B 组 RPC 调用，本身无其它调用方）：

| # | 位置 | 内容 | 检索证据 | 置信度 | 处置建议 | 风险 |
|---|---|---|---|---|---|---|
| 30 | `crates/bot/src/store.rs:1565` | `memory_candidate_belongs_to_bot` | 全仓只有 `crates/engine/src/rpc.rs:5402`（`ReviewBotMemory` 处理器内）调用 | 中 | 随 `ReviewBotMemory` 一起处理；若保留该 RPC 则保留 | 低 |
| 31 | `crates/bot/src/store.rs:1793` | `edit_memory_candidate` | 全仓只有 `crates/engine/src/rpc.rs:5454`（`EditBotMemoryCandidate` 处理器内）调用 | 中 | 同上 | 低 |

### C. 低置信度 / 需产品确认：配置项持久化但运行时从不生效

| # | 位置 | 内容 | 检索证据 | 置信度 | 处置建议 | 风险 |
|---|---|---|---|---|---|---|
| 32 | `crates/proto/src/bot.rs:256`（默认常量 `:18`） | `BotPolicy.max_open_tickets`（默认 20） | 只在 `crates/bot/src/store.rs:200,207,219,1822,2146` 读写并序列化；全仓 Rust 没有任何地方读它做比较或拦截（无「未关闭工单数 ≥ 上限」检查）；UI `apps/zgx/ui/screens/bots/settings_tab.luau:751-761` 有可编辑控件（`bots.settings.open_tickets`），`apps/zgx/ui/screens/bots/wizard.luau:64` 固定发 20 | 高（事实确定）／处置需产品确认 | 要么在创建/调度工单处补上真正的上限校验，要么先从 UI 与类型里删掉，避免用户改了没反应 | 删除字段会波及 proto 序列化与 UI 表单；补校验会改变现有行为（可能拒绝创建工单）。作为「死配置」建议先确认意图 |
| 33 | `crates/proto/src/bot.rs:246` | `ProjectBinding.max_concurrent`（项目级并发上限） | 写入 `crates/bot/src/store.rs:233,242,2338`，读出 `:2182,2251`；`crates/engine/src/bot/dispatch.rs:317` 设 `None`；唯一的逻辑读取者是死函数 `project_allows`（`crates/bot/src/project.rs:149`）；调度器 `crates/engine/src/bot/scheduler.rs` 只用 Bot 全局 `bot.policy.max_concurrent_tickets` 与共享模式的 per-space busy，不读项目级上限；UI `settings_tab.luau:276-277` 只是原样透传 | 高（事实确定）／处置需产品确认 | 要么在调度器里接上（按项目限制并发），要么删除字段 | 删除字段会改 proto 与 UI 透传；补逻辑会改变并发行为 |

### D. 已核实不是死代码的「疑似项」（防止误删）

- `crates/bot/src/delivery.rs` 整模块、`crates/engine/src/bot/reconcile.rs`、`supervisor.rs`、`watcher.rs`：被 `supervisor.rs:35,43,84` 与 `watcher.rs:407-417` 调用，活。
- `crates/bot/src/memory.rs`（`MemoryCandidate`/`MemoryKind`/`MemoryReview`/`may_auto_accept`）与 `crates/engine/src/bot/memory.rs`：`propose_from_result` 由 `crates/engine/src/bot/watcher.rs:401` 调用，`accept_candidate` 由 `crates/engine/src/bot/memory.rs:31`（自动接受）及 RPC 调用，活。
- `crates/bot/src/completion.rs`、`state.rs` 的 `transition`/`after_failure`/`unblock_need`/`TicketAction`、`ids.rs` 全部导出：被 `store.rs`、`dispatch.rs` 调用，活。
- `crates/engine/src/bot/` 内低引用但文件内自用的函数：`stale_leases`、`restore_watchers`、`monitor_workers`、`is_worker_branch`、`unsafe_to_remove`、`status_label`、`ticket_line`、`render_result`、`escape_prompt_data`、`dispatch_by_key`、`set_ticket_attempt` 等，均在同文件有调用。
- `crates/bot/templates/AGENTS.md`、`templates/skills/bot-guide/SKILL.md`：由 `crates/bot/src/files.rs:167,182` 的 `include_str!` 编译进库，活。
- `crates/engine/src/bot/feishu_webhook.rs`：由 `crates/engine/src/lib.rs:446` 的 `spawn_from_env` 接入，活。
- `crates/engine/src/bot/outbox.rs`：由 `crates/engine/src/bot/supervisor.rs:39,47` 的 `flush` 调用，活。
- `context_rotate_percent` 字段：由 `crates/engine/src/bot/mod.rs:255,353` 读取并在 `crates/engine/src/rpc.rs:5013,5072` 校验范围，活（对照 A 项 `max_open_tickets`）。
- `crates/mcp/src/tools.rs` 的 8 个 `bot_*` 工具（`BOT_TICKET_CREATE/UPDATE/LIST/GET`、`BOT_PROJECT_LIST`、`BOT_MEMORY_REMEMBER`、`BOT_TICKET_STEER`、`BOT_TICKET_ANSWER`，常量在 52-59 行）：全部在 `tools.rs:1420-1434` 的 `bot_tool` match 中分派到真实处理函数，并按 `origin.bot_id.is_some()` 过滤可见性，**无悬空工具定义**。
- `crates/doc/src/registry/bots.rs`（`KIND_BOTS`/`SyncedBot` 等）：被 `crates/engine/src/bot/mod.rs:121,130,146,151`、`crates/engine/src/rpc.rs:4911-5035`、`workspace_host.rs` 调用，活。
- `apps/zgx/ui/screens/bots/{board,face,inbox,init,list,section,settings_tab,wizard}.luau` 全部被引用；`apps/zgx/ui/assets/bots/*.gif` 6 个由 `face.luau:16,36` 动态拼路径使用；`default_cute_{white,black}.png` 由 `face.luau:52-53` 使用。
- `crates/rpc/src/lib.rs:823-829` 的 `local_only` 列表：是桌面/本地 RPC 的受控方法名单，不是死配置。

## 三、本次审计覆盖范围与结论清单

已覆盖并逐项检索：

| 区域 | 检查了什么 | 结果 |
|---|---|---|
| `crates/bot/src/*.rs`（12 文件） | 所有 `pub` 项的仓外引用、`pub use` 导出链、测试引用 | 死项见 A 组 #1-#16、#30-#31；其余活 |
| `crates/engine/src/bot/*.rs`（15 模块） | 所有 `pub` 函数/类型的调用点与模块接入（`mod.rs:14-29` 声明） | 死项见 A 组 #17-#21；其余活 |
| `crates/mcp/src/tools.rs` | 8 个 bot 工具定义→`bot_tool` 分派→`list()` 过滤 | 全部接通，无死工具 |
| `crates/rpc/src/lib.rs` + `crates/engine/src/rpc.rs` | 全部 `*_BOT_*` / `BOT_*` / `*TICKET*` 常量的 UI/MCP/测试/桌面调用方 | 8 个无仓内调用方 RPC（B 组）；其余活 |
| `crates/proto/src/bot.rs` | 所有 `pub` 类型/字段的跨 crate 引用与执行逻辑 | 全部类型在用；2 个字段操作上不生效（C 组） |
| `apps/zgx/src/bots.rs` + `apps/zgx/ui/screens/bots/*.luau` + `apps/zgx/ui/assets/bots` | 桌面对话桥、UI 调用字符串、资源文件 | 全部有引用；无死界面文件 |
| 全库旧名/别名 | `ticket_create`/`ticket_update`/`ticket_list`/`ticket_get`/`ticket_steer`/`ticket_answer`/`project_list`/`memory_remember`/`memory_recall`（不带 `bot_` 前缀） | 0 命中；唯一 `memory_recall` 在 `crates/engine/src/bot/prompt.rs:204` 是反向断言（验证提示词**不**含它） |
| feature flag / 版本门控 / 占位 | `cfg(feature`、`if false`、`#[allow(dead_code)]`、`#[deprecated]`、`todo!`/`unimplemented!` | Bot 代码中 0 命中；仅有 `lease.rs:91,108,131` 的平台 `cfg(unix/windows/其它)` 正常分支 |
| CLI 子命令 | `crates/cli/src/`、`apps/nia/src/` | 无 Bot 相关子命令，无可删项 |
| 枚举变体 | `NeedKind`、`TicketCompletionPolicy`、`CheckoutMode`、`DeliveryStage`、`TicketStatus` 等的构造点 | 均有构造/分支使用，无死变体 |

结论：Bot 功能里**没有大规模的「陈旧新架构并存」残留**（旧工具名、旧模块引用都已清干净），真正的遗留是上述 4 类：两个被取代后整模块留存（`stage.rs`、`project.rs`）、21 个失去最后调用方的独立函数/类型/常量、8 个预留但未接线的管理 RPC、2 个可配置但不生效的策略字段。建议先做 A 组（低风险、纯删除）与 `stage.rs`/`project.rs`，B 组与 C 组需产品确认后再处理。
