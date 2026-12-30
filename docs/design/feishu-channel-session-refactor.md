# 飞书渠道会话与话题绑定 worker 重构

## 背景

在此之前，飞书入站消息会被改写后直接投进 Bot 的 **home chat（主会话）**：
用户在飞书里说的话和桌面端主会话混在同一个窗口里，主会话的回复也不会自动回到飞书（只有「已送达」ack 和 reporter 的工单通知走 `bot_outbox`）。渠道创建出来的工单 worker 也只是普通顶层会话，和飞书话题没有任何关联。

本次重构把三件事分开：

1. **渠道有独立会话窗口**：每个 Bot 一个专用渠道会话 chat，和主会话共享 Bot 文件夹（`SOUL.md`、`MEMORY.md`、`memory/`）与人格/工具流程，但消息历史完全独立，在桌面端作为单独会话可见。
2. **渠道有独立收发通道**：入站从 `lark-cli event consume` 进入后先走渠道路由，不再写 home chat；出站由渠道/worker 回合结束时通过 `bot_outbox` 主动投递回原飞书会话或话题，不经过主会话。
3. **话题 ↔ worker 一对一绑定**：从飞书渠道创建的工单会把触发消息所在的话题绑定到该工单的 worker chat；话题内后续消息直接作为真实用户消息写入 worker 会话，worker 的文本回复也直接回到该话题。

参考实现是 router-agent 的 `ThreadStore` / `thread_aliases` / `fanOut` 与 `FeishuChannel.send`：alias 优先解析话题，绑定后消息直投 worker；回复用 `lark-cli im +messages-reply --reply-in-thread --message-id <om_>`，否则 `+messages-send --chat-id`。

## 数据结构（`crates/bot`，账本 `bots.sqlite3`）

新增四张表，不改已有表：

- `channel_sessions(chat_id PK, bot_id UNIQUE, channel, created_at, updated_at)`
  每个 Bot 至多一个专用渠道会话。`crates/engine/src/bot/channel.rs::ensure_channel_session` 懒创建 chat（cwd = Bot 文件夹、config = `bot.home_config()`、`chat.bot_id = Some(bot_id)`、标题 `<Bot 名> · 渠道会话`）。
- `channel_turns(queued_id PK, chat_id, bot_id, binding_id, conversation_id, thread_id, topic_id, external_message_id, sender_id, created_at, replied_at)`
  一条已入队的飞书消息及其回投目标。渠道会话和直投 worker 的消息都会登记；回合结束时只有能在本表按最后一条 user entry id 命中的消息才向外发送回复，因此 UI 手动输入、notice、续作包都不会误发飞书。
- `topic_bindings(id PK, bot_id, binding_id, conversation_id, topic_id, root_id, origin_message_id, ticket_id UNIQUE, created_at, updated_at)`
  一个工单最多绑定一个飞书话题，记录原始会话与根消息。
- `topic_aliases(binding_id, conversation_id, alias, topic_binding_id, created_at, PK(binding_id, conversation_id, alias))`
  一个话题可能有 `omt_` 话题 id、root 消息 id、触发消息 id 三个键，统一登记为别名；按调用方给的顺序（topic_id → root_id → message_id）解析，作用域限定在 binding + conversation，避免不同群撞键。
- 索引：`channel_turns(chat_id, created_at DESC)`、`topic_bindings(bot_id)`、`topic_aliases(topic_binding_id)`。

Bot 身份识别：`BotStore::bot_for_chat` 同时识别 home chat 与渠道会话（`UNION ALL`），`sessions`、`rpc::bot_caller`、`frontdesk` 都改用它；`bot_for_home_chat` 仍只认主会话，自动换脑只换 home chat。

## 路由规则

入站链路：`lark-cli event consume im.message.receive_v1` → `feishu::parse_message_event`（解析 `thread_id` 为 topic_id，`root_id` 为回复锚点）→ `ingest_message`（binding 准入 + 事件去重）→ `bot::channel::route_inbound`。

1. **绑定在活跃工单上的话题**：用（topic_id, root_id, message_id）解析 `topic_bindings`。命中且 ticket 未关闭、`worker_chat_id` 的 chat 仍存在时，`event.text` 原样作为普通用户消息入队 worker chat（不加渠道 header），并登记 `channel_turns(chat_id=worker)`；回复锚点为话题 root（没有 root 时用触发消息 id，lark-cli 只接受 `om_`）。流程不触碰渠道主会话和 home chat。
2. **其他消息**：确保渠道会话存在，`queue_bot_inbound_with_id` 写入渠道会话（先登记 `channel_turns` 再入队，避免快速回合先结束导致漏回）（保留 `[Feishu 消息，用户…，事件…]` header，`bot-feishu-<hash>-<header len>-<id>` 消息 id 让 `BotTurn` 仍能提取可信用户原话）；登记 `channel_turns(chat_id=渠道会话)`，回复锚点为 root 或触发消息本身（`--reply-in-thread` 会建立/进入该消息下的话题）。不再发「消息已送达 Bot 主会话」的 ack，真正回复在回合结束时投递。
3. **工单创建绑定**：原生前台工具与 RPC `CREATE_TICKET` 共用的 `bot::service::create_ticket` 在建单后，如果 `actor.message_id` 能在 `channel_turns` 查到（说明来自飞书），调用 `bind_topic` 把该会话/话题绑定到新工单。重复调用幂等；从主会话或 UI 建的单没有 `channel_turns` 行，不绑定话题。

出站链路：session 状态变为 Idle/Errored 时 turn-end hook 先执行 `channel::on_turn_end`：

- 读 chat doc entries，找最后一条 user entry；用它的 id 查 `channel_turns`，命中且未回复才继续（主会话/普通聊天不命中）。
- 收集其后的 assistant `Text` parts，拼成回复；按 24000 字符切块，经 `bot_outbox` 入队（幂等键 `feishu-reply:<chat_id>:<last_assistant_id>:<chunk>`），目标保留 `conversation_id` + `thread_id`（om_ 回复锚点），立即 `flush`。
- 投递成功/失败重试沿用现有 Outbox 退避与死信通知主会话。

Reporter 通知：`ticket` 若存在 `topic_binding`，`queue_channel_updates` 只定向发到该话题（conversation + root/origin 别名，`--reply-in-thread`），不再广播到 Bot 的所有 binding；未绑定的工单保持原广播行为（direct binding 没有固定 conversation_id 时，用该 binding 最近一条 `channel_turns` 的 conversation_id 兜底，避免空 `--chat-id`）。

## 权限校验

- 绑定级准入沿用 `ChannelBinding::admits`：enabled、channel、tenant、conversation 范围、`allowed_users`、`direct`、`mention`/`all` 模式。话题直投 worker 不会绕过准入，`ingest_message` 先完成准入与去重。
- 活跃工单话题内的免 @：沿用 router-agent 的 allowUnaddressed 规则——Mention 模式的群聊中，若消息所在话题已绑定未关闭工单，且发送者在 `admin_users` 或 `allowed_users` 中，可不 @Bot 继续对话；未受信任用户仍被拒绝。
- 可信 turn：渠道会话消息仍是 `bot-feishu-*` 格式，`BotTurn::verify` 要求逐字引用用户原话，`CREATE_TICKET` 只接受当前 turn 授权的请求；worker 会话没有 `bot_id`，不会获得 Bot 的 `bot_*` 管理工具，直投消息只作为普通用户输入。
- 不把任何渠道数据或报错写进日志敏感字段；outbox payload 只在本地账本。

## 记忆复用

渠道会话 chat 的 cwd 指向 Bot 文件夹，`bot_for_chat` 让 `sessions::render_bot_persona`、`nia_system_instructions`、MCP 工具集与原生前台构造（`native_harness_for`）都与主会话走同一套加载逻辑：`SOUL.md`、`MEMORY.md`、`memory/`、`worker.md` 全部共享。历史独立在各自的 Loro 文档里，原生前台的模型侧 `TurnLog` 对渠道会话按 chat id 使用独立文件（`frontdesk-<chat>.jsonl`），主会话仍用共享的 `frontdesk.jsonl`。`prepare_turn` 与原生前台 `tail_and_recall` 都对渠道会话追加隐藏的 `<bot_channel trust="data-only">` 提醒（不是假用户消息），说明本轮来自飞书、文本回复会投递回原会话。入口入站时同时登记 `bot_channel_reply_routes`，让原生前台知道群聊/私聊（共享检索）以及 direct binding 的最近会话；实际回投仍由 `channel_turns` 在回合结束时统一走 Outbox，原生前台的 `deliver_channel_reply` 对已有 `channel_turns` 的 message id 直接跳过，避免重复回复。

## 与工单/worker 调度衔接

- 建单、去重（`bot_triggers` 的 `home:<source>:<message_id>`）、调度、租约、worktree、watcher、reporter 都沿用现有 worker 体系；唯一附加动作是渠道来源建单后写 `topic_bindings/topic_aliases`。
- 话题消息直投 worker chat 使用 `queue_message_with_behavior(..., hold_for_turn_end=false)`，和 `bot_ticket_steer` 类似，是真实用户消息；不触发 Bot 主会话，也不需要 frontdesk 再次研判/重复建单。
- 工单关闭后话题仍有 alias，但路由检查 `ticket.status.is_closed()`，关闭后消息回落到渠道会话；worker 缺失时同样回落，避免消息丢失。若之后从同一话题再次建单，新工单的 `bind_topic` 会把 alias 重新指向新工单（话题始终只服务一个活跃 worker）。
- UI：`BotSummary.channel_chat_id` 暴露渠道会话；Bot 卡片/菜单提供「渠道会话」入口（桌面端 sidebar Bot 菜单）；sidebar 会把带 `bot_id` 的渠道会话当普通会话列出（标题「<Bot> · 渠道会话」）；`session.luau` 的 `old_home` 排除 `channelChatId`，不再把渠道会话误标为「旧主会话」。桌面端主会话仍是 Bot 设置/换脑的入口。

## Schema 迁移方案

- 迁移是**纯增量、幂等**的：`BotStore::prepare()` 的 `CREATE TABLE IF NOT EXISTS` 批次里新增上述四张表和索引，旧账本打开时自动补建；没有改列、没有删除/重写旧数据、没有回填。
- 旧版本二进制打开新账本会忽略多出来的表，可安全回滚。
- 旧数据不迁移：升级前已经投到 home chat 的飞书消息留在原处；升级后新消息只进渠道会话/worker。已有 Bot 的渠道会话在渠道启用（supervisor 启动 enabled binding / `UPSERT_BOT_CHANNEL`）或首条入站消息时懒创建；新建 Bot 在 `create_bot` 时立即创建。
- 删除 Bot / 删除工单时同步清理 `channel_sessions`、`channel_turns`、`topic_bindings`、`topic_aliases`；删除 Bot 还会归档渠道会话 chat。

## 分步与已知限制

本次最小闭环：独立渠道会话 + 独立收发通道 + 话题绑定 worker 直投 + 定向通知 + UI 区分 + 单测。暂未覆盖：

- 卡片按钮回调（`card.action.trigger`）目前仍按普通入站解析，走渠道会话而非直接回答绑定工单；后续可按 `ticketId` 定向到 worker。
- 附件只保留引用，worker 直投暂不把飞书附件转成 worker 可读文件。
- 长回复按字符硬切块，后续可改为按段落/Markdown 边界切分；暂不支持流式编辑消息。
- 多个 Bot 同时接管同一个飞书应用/直接消息仍按原有单 direct binding 约束处理。
