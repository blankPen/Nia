# Bot 交互式提问（复用会话既有问题浮层）

## 背景

Bot 主会话里，需要用户拍板的时候（比如「PR 检查全过，要合并吗？」）此前只能
写一段文字让用户自己回。用户想要的是「给几个可点选项，点一下鼠标就完成选
择」，并且点选就是用户明确的输入：点「合并 PR」就等于用户说了「合并 PR」，
Bot 按这一句继续；不想点也可以直接在浮层里打字，或者纯文字问答。

主会话本来就有问题流程：agent 通过 `RunControls::request_input` 提问，会话把
问题写成 `MessagePart::Input`，桌面端用 composer 浮层（`ds/composer_ask`）显
示，用户点选/键入走 `RespondInput` 回到会话。第一版给 Bot 另做了一套
`[提问] + <!--nia-question:-->` 文本 notice 加自绘卡片，两套并存、样式也和
主会话不一致。这版把 Bot 的提问接进既有链路，删掉自绘卡片。

## 既有链路（为什么可以直接复用）

- 会话层：`crates/engine/src/sessions.rs` 的 `RunControls.request_input` 把
  `Vec<UserInputQuestion>` 递给运行管线；管线发 `AgentEvent::InputRequested`，
  写一条 `MessagePart::Input { request_id, questions, resolved: false,
  answers: None }` 到 assistant 消息流（Loro CRDT + SQLite 的会话文档），
  状态变 `AwaitingInput`，并挂起 pending resolver。回答走
  `sessions.respond_input(chat_id, request_id, answers)`：解开 oneshot 并写
  `InputResolved { answers }`，`Input` part 被标为 `resolved: true` 且记录
  `answers`。答案随聊天文档持久化并同步到其它设备；答完浮层消失，Input
  part 留在文档里作为终态记录。运行结束/中断时挂起的 resolver 会收到空答案，
  Input part 终态 resolve。
- 桌面端：`apps/zgx/src/chat.rs` 的 `asked` / `ask_value` 把未解决的
  `MessagePart::Input` 投影为 session.ask（`kind: "question"`，选项就是
  `UserInputQuestion.options` 的字符串列表，`multi` 来自 `multi_select`；
  单问题且 options 是 `["Yes","No"]`、header 以 `Approve` 开头时走审批浮
  层）；`session_value` 即使状态不再是 `AwaitingInput` 也会从 entries 算出
  浮层。`respond` 把点选/键入拼成 `{questionId, labels}` 发 `RespondInput`。
  UI 侧 `screens/chat/asks.luau` 绑定 `store.answer` → `ds.Composer` →
  `ds/composer_ask.luau` 渲染（单选点选即提交、多选勾选后 Submit、也可键入
  自定义回答）。`bot_heartbeat` 只禁用普通输入，不影响浮层。
- 回答的落点：
  - 有 live run（原生前台 / 其它 harness 正在跑）：`sessions.respond_input`
    解开工具等待的 oneshot，工具把用户选择作为 tool result 交还模型，**同一
    回合**继续。
  - 无 live run（外部 harness/slim 模式经 RPC/MCP 提问，或引擎重启后重新回
    答）：`crates/engine/src/doc_host.rs` 的 `RespondInput` 处理走既有
    orphan fallback——找到未解决的 `MessagePart::Input`，非空答案用
    `respond_input_prompt(&questions, answers)` 作为用户新消息重新派一轮；
    空答案直接把 part 标为 resolved。所以点选仍是用户一次明确输入。

## 本次改动

### 1. 原生前台（引擎内 Bot 主会话、渠道会话）

- `crates/frontdesk/src/executor.rs`：`ToolContext` 增加
  `input: Option<InputBridge>`。`InputBridge` 包两件事：`ask` 是
  `RunControls.request_input` 同签名的调用（发问题、等答案），`record_answer`
  把用户回答记进本轮的用户原话集合；`ToolContext::user_words()` = 原始
  `user_text` + 已收到的提问回答。原话校验（`allow`、`verify_quote`、开单
  `request` 引用等）统一改看 `user_words()`，于是点选的选项文字能和用户亲
  口说的一样用于授权与开单。
- `crates/engine/src/bot/native.rs`：`NativeHarness::run` 把
  `controls.request_input` 通过 `NativeFrontDesk::with_ask_user` 注入
  `ToolContext`。`bot_ask_question` 重写：
  - 心跳轮次（`source == "heartbeat"`）与无用户原话授权的轮次拒绝；
  - 参数经 `crates/engine/src/bot/question.rs` 校验并生成既有
    `UserInputQuestion`（`id: "q1"`，question 非空截 600、options 2~3 个
    非空互异字符串各截 60、header 可选默认「需要你选择」截 24、
    `multiSelect` 默认 false）；若 header 以 `Approve` 开头且 options 恰为
    `["Yes", "No"]` 给 header 加 `Nia · ` 前缀，避免被桌面端误判成工具审批
    浮层；
  - 没有 `InputBridge`（无头/不能在会话里显示浮层的入口）明确报错，不假装
    用户已回答；
  - 调 `input.ask(vec![question]).await` 原地等待用户点选/键入：有答案时把
    labels 去空白拼成 `userInput`，`input.record_answer` 记入本轮，返回
    `{status:"answered", selected, userInput, options, note}` 与回执
    「用户选择：…」；空答案/关闭/中断（oneshot closed）返回
    `{status:"closed", options, note}` 与回执「用户未回答提问」，不记入用户
    原话。
  - 工具 schema 只有 question/header/options/multiSelect，**没有答案参
    数**：模型不能自问自答，只能等浮层回来。
- `crates/engine/src/bot/prompt.rs`：提示词改为把需要拍板的选择交给
  `bot_ask_question`（选项文字写明「选它就是授权做哪件具体的事」，如「合并
  PR」「先不合并」），工具会停在那里等用户；等待期间绝不代答或把没选当成
  同意；点选只授权该选项声明的动作、不能外溢（合并 ≠ 发布），键入按原文
  理解。

### 2. RPC / MCP 路径（外部 harness、slim 模式；无 live resolver）

- `crates/engine/src/doc_host.rs` 新增 `append_bot_question`：把
  `UserInputQuestion` 写成一条完整（`status: Complete`）的 assistant 消息，
  内含 open 的 `MessagePart::Input { request_id, questions, resolved: false,
  answers: None }`，按 `bot-question-{request_id}` 幂等，`persist_fork` 落文
  档。这和 sessions 管线写的是同一种 part，桌面端天然用同一浮层渲染。
- `crates/engine/src/rpc.rs` 的 `BotAskQuestion` 改用上述函数，返回
  `{shown: true, requestId, status: "waiting_for_user", options, note}`；
  心跳会话（`Caller::Agent{chat}` 是该 Bot 的心跳会话）拒绝提问。没有 live
  resolver 时用户回答由 `RespondInput` 的 orphan fallback 作为新用户回合
  继续。
- `crates/mcp/src/tools.rs`、`crates/rpc/src/lib.rs` 的 `bot_ask_question`
  描述/参数同步为 question/header/options/multiSelect。
- `crates/proto/src/bot.rs` 第一版新增的 `AskQuestion` /
  `AskQuestionOption` / notice marker 全部移除，线上类型回到原样。

### 3. 界面

- 删除第一版的 `screens/chat/bot_question.luau`、对应样式
  （`ds/transcript.luau` 的 question 角色、locale 文案键、
  `screens/chat/bot_messages.luau` 与 `session.luau` 的自绘卡片接线）及
  `tests/bot_question.test.luau`。桌面端 Rust 未改，桌面端沿用既有的
  `asked` / `ask_value` / `ds/composer_ask` 浮层。
- `apps/zgx/ui/chat_fixture.luau`：新增 `bot_ask_question` /
  `bot_ask_question_multi` fixture 命令（在 `bot_main` 打开的 Bot 主会话上
  发布与 `chat.rs` 产出的同形状 `ask`）；`stub.answer` 回答后把 overlay
  关掉（`ask = ui.null`），模拟真实 host 解析 Input part 的行为。
- `apps/zgx/ui/tests/chat_bot_question_overlay.test.luau`：Bot 主会话浮层出
  现、单选点选即提交、回答后浮层关闭、多选等多轮勾选后 Submit。

## 保留的边界与终态

- **持久化 / 跨设备**：问题与答案都在会话文档的 `MessagePart::Input` 上
  （`resolved` + `answers`），随 Loro CRDT 同步；没有第二套状态或新表。
- **终态**：答过的 part 不再出现在浮层（`asked` 只找未解决的 Input）；被关
  闭/中断的 part 以空答案 resolve；未答的旧问题留在文档里但不会成为浮层
  （只有最新未解决 Input 被选）。RPC 路径回答后 orphan fallback 会把 part
  stamp 为 resolved。
- **授权只覆盖所选选项**：工具结果要求模型只按所选选项声明的动作继续；
  `record_answer` 把所选文字记为原话，因此后续工具只能以这段文字能支持的
  请求通过原话校验，外溢动作（比如发布）没有被授权。
- **不能自问自答**：`bot_ask_question` 没有答案参数，唯一答案来源是
  `request_input` 的 oneshot（由用户 `RespondInput` 解开）或 RPC 路径的
  `RespondInput` 新回合；无桥、非法选项、心跳、未授权轮次都直接拒绝；用户
  关闭返回 `closed`，不编造选择。

## 取舍与已知限制

- live 路径（原生前台）的提问在工具内等待答案，等待期间该回合状态为
  `AwaitingInput`；如果用户一直不答也不关，回合保持等待，直到用户回答或中
  断运行。这是既有 request_input 的行为。
- RPC/MCP 路径没有 live tool 等待答案：工具立刻返回
  `waiting_for_user` 并结束模型本轮；用户回答后是一个新的用户回合（orphan
  fallback），因此那个「同一工具调用」不会再收到答案——与外部 harness 既
  有 `request_input`/orphan 机制一致。选项只支持纯字符串（沿用
  `UserInputQuestion.options` 既有形状），没有第一版设想的每项
  `effect`/`description` 独立字段；「选它授权什么」写在选项文字里。
- 浮层的自定义键入回答就是 `labels` 里的文字，不再有 `其他：…` 前缀或
  notice 文本解析。
- 多选由模型的 `multiSelect` 决定；单选问题点一个选项即提交整页答案，与
  普通会话的浮层行为一致。
- Bot 最终回复可能出现在问题/答案之后（模型在工具返回后继续写），与普通
  会话里 agent 提问后的消息顺序一致。

## 验证

- Rust：`nia-engine` 单元测试 `crates/engine/src/bot/question.rs`（构造既有
  `UserInputQuestion` 与参数校验）；集成测试
  `crates/engine/tests/bot_native.rs`：
  - `ask_question_waits_for_the_overlay_and_feeds_the_answer_into_the_turn`
    （工具挂起等 oneshot，答案成为 tool result 与本轮用户原话，后续工具可以
    引用所选文字开单）；
  - `ask_question_rejects_bad_input_and_never_invents_an_answer`（无桥报
    错、非法选项不触达浮层、关闭返回 closed、心跳拒绝）；
  - `ask_question_through_the_session_overlay_writes_and_resolves_the_input_part`
    （真实 mock 模型 + 会话管线：文档出现 open 的 `MessagePart::Input`、状
    态 `AwaitingInput`、不写用户消息 → `sessions.respond_input` 提交 label →
    工具结果回流模型、Input part `resolved: true` + `answers` 记录、浮层消
    失、最终回复）。
- Luau：`apps/zgx/ui/tests/chat_bot_question_overlay.test.luau` +
  既有 `chat_question_pick.test.luau` / `chat_question_back.test.luau`（浮层
  单选/多选/多页行为）。
- 视觉验证：`scripts/dev.sh shots NIA-104 …` 离屏渲染 Bot 主会话浮层（暗色
  中文）：`chat-bot-question.png`（单选，含可选自由输入与提交）、
  `chat-bot-question-multi.png`（多选）、`chat-bot-answered.png`（点选后浮
  层关闭、输入框恢复）。基分支没有 Bot 提问 fixture 且旧方案是自绘卡片，缺
  真实 Before（说明见 PR）。
