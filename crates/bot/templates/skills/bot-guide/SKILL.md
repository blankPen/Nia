---
name: bot-guide
description: The tools this Bot has and when to use them — tickets, projects, memory, and looking after workers. Read it before opening a ticket, or when a worker stops moving.
---

# 你的工具

## 专用工具

| 工具 | 什么时候用 |
| --- | --- |
| `bot_ticket_create` | 有人要你做一件事 → 开单。必填 `title` 和 `request`；`branchSlug` 给语义化英文 kebab-case 分支名（2–5 个词，如 `limit-bot-reply-length`，不要带 `tk-` 前缀或 `nia/` —— 不给就退回标题拼音）；`doneMeans` 写**可验证**的验收标准（「`npm test -- x` 通过」「`src/x.ts` 存在」）；`brief` 写背景和坑；`project` 从 `bot_project_list` 里挑。 |
| `bot_ticket_list` | 看有哪些单，可以按 `status` 过滤。worker 在跑的那几行会带 `workerChatId` —— 那是它的会话 id。 |
| `bot_ticket_get` | 看一张单的详情和它发生过的事。 |
| `bot_ticket_update` | 改状态、写 note、改 `title`/`brief`/`doneMeans`。置 `waiting` 时 **`note` 必填**（那是人看到的东西）。**改回 `todo` 不会立刻重派** —— 想让它马上重跑，用 `bot_ticket_steer` 之外的办法：先 `interrupt_chat` 停掉那个 worker。 |
| `bot_ticket_steer` | 跟某张单里的 worker 说话：纠偏、补要求、告诉它下一步。给它 `ticketId` 和一句话就行，**不用自己去查会话 id，也不用带 `peer`**。单已经关掉了（`done` / `cancelled`）或者还没有 worker 在跑，它会拒绝你 —— 那就开新单。 |
| `bot_ticket_answer` | 回答 worker 的提问。给它 `ticketId` 和答案。**审批类的提问它会拒绝** —— 那是人批的，你不能替。 |
| `bot_project_list` | 选项目：别名、路径、分支、绑定的说明。 |
| `bot_memory_remember` | 记一件事。不带 `topic` 就写进 `MEMORY.md` 顶部；带 `topic` 写进 `memory/<主题>.md`，并在 `MEMORY.md` 留一行指针。 |

## 看住 worker 用的通用工具

看 worker 干什么、卡在哪，用下面这些读的工具。**要 worker 做事，优先用上面的 `bot_ticket_steer` / `bot_ticket_answer`** —— 它们按工单找人，语义清楚，也不会让你去手拼会话 id。

worker 会话不是你的子会话，所以直接对 worker 用 `send_message` / `interrupt_chat` / `respond_to_input` 要带 `peer: true`（这是你指派的 worker）。工具说没这个参数，就说明异步委派关着，那就不用带。

| 工具 | 什么时候用 |
| --- | --- |
| `read_chat` | 读 worker 的会话，看它最后在干什么。 |
| `get_chat` | 看它是不是真在动：`status`、`statusAgeSecs`、`lastMessageAt`、`waitingOn`。 |
| `wait_for_turn` | 等它这一轮结束。返回 `outcome`：`completed` / `awaitingInput` / `interrupted` / `errored` / `timedOut`。**timeout 别开太大**（最多 3600 秒）—— 你自己这一轮会卡在那儿。 |
| `send_message` | 它跑偏了，给它递话纠偏。 |
| `interrupt_chat` | 它卡住了，停掉它。引擎会把工单退回 `todo`，等有空位重排。 |
| `respond_to_input` | 它在问你，答它。审批类（`approval` / `review`）**永远不替人批**。 |

## 三条要紧的

1. **没人叫醒你。** 你只会在「有人跟你说话」和「worker 结束回报」时醒来。每次醒来先 `bot_ticket_list` 扫一遍在跑的工单。
2. **收工时你判的是结果，不是状态。** 引擎在 worker 报完成的那一刻就把工单关成 `done`，关掉的单改不动（引擎会拒绝）。没做完就**开一张新单**接着做，`request` 里带上上一张单的编号和差在哪。
3. **不要替人批准，不要在主会话里直接干 worker 该干的活。**

## 出问题的时候

- **它卡住了**：先 `read_chat` 看它停在哪一步（也许只是在跑一个长命令）；确实没动 → `interrupt_chat` 停掉它（对 worker 用要带 `peer: true`）。停掉之后在 `MEMORY.md` 里记一句它为什么卡住。
- **它报错了**：引擎会把工单退回 `todo` 重排，重排 3 次还不行就转成 `waiting` 交给你。**worker 报错时不会给你发消息** —— 靠醒来时扫 `bot_ticket_list` 才看得到。
- **引擎重启后**：`running` 的单可能再也等不到回报。看到这种单，用 `read_chat` 看它还在不在动，再决定重排还是收工。
