# Bot 交互式提问（AskQuestion 卡片）

## 背景

Bot 主会话里，需要用户拍板的时候（比如「PR 检查全过，要合并吗？」）此前只能
写一段文字让用户自己回。用户想要的是「给几个可点选项，点两下鼠标就完成选择」，
并且要走正常的用户消息流：点「合并」就等于用户明确说了「合并」，之后 Bot 按这
一句继续；不想点也可以直接打字或纯问答。

## 方案：聊天文档即事件日志，卡片终态是派生投影

不新增第二套状态账本。问题本身是一条写进当前会话聊天文档的 assistant 状态消
息（和 `[心跳]`、`[工具调用失败]` 这些 engine notice 同一条管道，复用 NIA-88
「文档/事件驱动、展示层投影」的思路）：

- 引擎侧 `bot_ask_question` 生成结构化 `AskQuestion`，以
  `[提问] {question}\n1. {label} — {effect}\n…<!--nia-question:{json}-->`
  的文本经 `doc_host.append_bot_notice` 幂等追加到聊天文档（Loro CRDT +
  SQLite）。随聊天文档同步跨设备可见，重启/升级后仍在，不需要迁移或新表。
- 回答的唯一来源是**该会话里问题之后的下一条用户消息**：点击选项就是把选项的
  label 作为普通用户消息 `chat.send` 出去；用户直接打字发消息同样落在这里。
- 桌面端 `screens/chat/bot_messages.luau` 在 `for_session` 里按消息顺序扫描，
  为每条 `[提问]` 派生 `answer`：
  - 问题之后第一条 user 消息匹配某个选项 label → `selected`（单选项）；
    多选按 `、` 分隔后全部匹配选项 label → `selected` 多个；
    `其他：…`（或 `某选项、其他：…`，且 `allowCustom`）→ `selected` 自定义；
  - 用户发了别的内容 → `expired`（reason `typed`）；
  - 问题之后先出现新的 `[提问]` → `expired`（reason `superseded`）；
  - 其后还没有消息 → `active`。
- 终态不是存的，是每次从文档投影出来：跨设备、重开、重载后都由同一份消息得
  出同样的终态，没有需要两边同步的状态字段，也不存在两边不一致的问题。

## 数据结构与入口

- `crates/proto/src/bot.rs`：`AskQuestion { id, header?, question, options,
  multiSelect, allowCustom }`、`AskQuestionOption { id, label, effect?,
  description? }`。`from_tool_args` 校验问题非空、选项 2~3 个、label 去重且
  截断；`render_notice` / `parse_notice` 往返；`next_question_id` 生成 `q-…`。
  `effect` 是「选这一项授权了什么动作」，桌面端在每项下方显示，提示词里要求
  Bot 写清。
- 工具：`bot_ask_question`（`crates/frontdesk/src/tools.rs` 原生前台、
  `crates/mcp/src/tools.rs` harness/slim 模式；后者经 RPC
  `BotAskQuestion`，引擎侧实现在 `crates/engine/src/rpc.rs`，和原生前台
  `crates/engine/src/bot/native.rs` 写同一种 notice）。工具 schema **没有答
  案字段**：`bot_ask_question` 只提问并返回「等待用户」，答案只能来自用户
  消息，Bot 无法自问自答。心跳轮次（`source == "heartbeat"`）拒绝提问。
- 提示词（`crates/engine/src/bot/prompt.rs`）：需要用户拍板且有明确互斥选项
  时用 `bot_ask_question`（场景不限：合并确认、方案选择、普通问答皆可）；能
  直接回答、已有授权或只是汇报就直接说。结论正文压成「结果一行 + 需决定一
  行」。点选只授权该选项 `effect` 声明的动作，不外溢（点了合并不等于授权发
  布）；等待用户点选或直接打字，绝不代答或把没选当成同意。

## UI 卡片

- `screens/chat/bot_question.luau`：卡片（`message message-question`，hook
  `chat.message.question`）。待选时单选是 `ds.RadioGroup`（点选即发送
  label），多选是 `ds.Checkbox` 列表 +「提交」（按选项顺序 `、` 连接）；允许
  自定义时提供「其他…」输入框，提交 `其他：…`。已选显示成功徽标与已选内容，
  选项置为只读；已失效显示中性徽标与原因（直接回复/被新问题取代），选项禁用。
  卡片内用 `sent` 防重入，一次点击只回答一次。
- `ds/transcript.luau` 增加 `question` 角色、`question_row` prop 与高度估算。
- `screens/chat/session.luau`：点击回调构造乐观用户消息（`store.new_id()`）
  推入 `store.messages` 再 `store.send({ session, text, message_id })`，卡片
  随消息到达立刻变为「已选」。行 key 带派生状态（`<id>#<status>`），因为
  transcript 的列表按 id 复用行节点，状态变化要让它拿到新快照。
- 文案键在 `locales/en.json`、`locales/zh-Hans.json` 的
  `chat.session.bot_question.*`。

## 与既有规则的关系

- **NIA-53**（工单回执不混进主会话气泡）：问题卡片是独立行（role
  `question`），不是用户气泡；notice 仍是文档里的一条 assistant 消息，回执
  过滤规则不变。
- **NIA-70**（渠道会话独立）：问题写在哪个会话的文档里，回答就只匹配**同一
  会话**里其后的用户消息；渠道会话里的提问与主会话互不串。
- 旧历史里 worker 会话实时的 `UserInputQuestion` 输入条（composer ask）不受
  影响。

## 取舍与未做项

- 不做「问题已过期后修改历史回答」或撤回：选择就是一条已发出的用户消息，
  改答只能再发消息。
- 多选 + 自定义同时提交时，自定义部分以 `其他：…` 作为最后一个 `、` 分段，
  解析器按分段识别；因此选项 label 不应包含 `、`（一般不会，且整串精确匹配
  优先）。
- Bot 最终正文通常写在 tool call 之后，会排在卡片下方；本轮没有在 UI 里重排
  「先总结后卡片」，模型遵守提示词的「结果一行 + 需决定一行」即可读。
- 桌面端 Rust 未改：提问卡片完全由 Luau 从 notice 文本投影，不依赖 zgx rev
  变更。

## 验证

- Rust：`nia-proto` 单测（notice 往返、2~3 选项校验）；`nia-engine` 集成测试
  `ask_question_persists_a_structured_card_notice_in_the_home_chat`（真实工具
  调用写入文档、可解析、工具回合不写用户消息、非法选项被拒、心跳拒绝）。
- Luau：`apps/zgx/ui/tests/bot_question.test.luau`（待选/单选点击只发一次、
  自定义回答、多选提交、直接打字失效且不阻塞、新问题取代旧问题、重载后仍为
  已选、文档原文保留）。
- 视觉验证：`scripts/dev.sh shots NIA-104 …` 离屏截图，见 PR 描述（基分支无
  此场景与 fixture，仅有 After）。
