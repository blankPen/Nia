# Bot 一期的界面与「自己选项目」改造

用户 2026-12-10 的四条要求，和对应的做法。走查证据见
[2026-12-10-phase1-bot-manual-walk.md](2026-12-10-phase1-bot-manual-walk.md)。

## ① 新建 Bot：单个弹窗，不要六步向导

参照物是用户给的两张截图（存放在 `~/.nia/workspace/uploads/`）：
`5babce2d-Clipboard_10.15.53_AM.png`（新建 bot 的弹窗）、`932ea12a-Clipboard_10.17.13_AM.png`
（Bot 设置页）。弹窗里只有四样能填的：

| 字段 | 取值 | 落哪 |
| --- | --- | --- |
| 名称 | 必填 | `bots.name` → 文件夹 slug |
| 它是谁，负责做什么 | 必填（可空则用模板） | `SOUL.md` |
| 智能体 | harness + model | `bots.harness` / `bots.model` |
| 电脑 | 写死「本地 Mac」 | 机器人跑在本地引擎上 |

其余参数一律给默认值、不进表单：`max_concurrent_tickets = 5`、`max_open_tickets = 20`、
`access = full-access`、`sandbox = workspace-write`、`checkout = worktree`。
模板按钮从 `bots/agent` 那几份人格模板里挑一个填进 SOUL。

## ② Bot 设置页：分组侧栏 + 精简

参照用户给的 `932ea12a-Clipboard_10.17.13_AM.png`（Orca 风格的 Bot 设置页）。结构：

- **智能体**：harness、model、权限（access/sandbox）
- **计划**：巡查、记忆维护 —— 一期不做，先不列
- **事项**：工单（数量与入口）
- **灵魂与记忆**：SOUL.md、MEMORY.md 的编辑与「记住一条」
- **访问权限**：Bot 能用的工具清单
- **通知**：一期不做，先不列
- **删除 bot**

侧栏只放分组，**设置项本身在右边**，不把设置项搬进侧栏。

## ③ 不绑定项目：Bot 自己按语义选

这是唯一有设计空洞的一条，所以先写清楚再动代码。

**池子从哪来**：设备已知的 Space 列表（registry 里的 `read_spaces()`）里，`device_id` 等于
机器人所在设备（本机引擎）的那些。也就是「这台机器上打开过的仓库」。可配的「本地仓库根目录」
以后再说；两者合起来的规则是：池子 = registry 的本地 Space ∪ 机器人自己已有的绑定
（老数据兼容）。机器人跑在本地（新建弹窗里「电脑」写死本地），所以池子就是本机的 Space。

**怎么匹配**：机器人拿 `bot_project_list` 拿到池子（space id、名字、路径、是否 git 仓库），
自己按语义挑一个，把 space id 或名字交给 `bot_ticket_create`。引擎侧只做**解析**，不做语义判断：

1. 给的是 space id → 就是它
2. 给的是名字/别名 → 先精确（忽略大小写），再前缀/子串匹配；仍多于一个 → 报错并列出候选
3. 什么也没给 → 机器人只有一个候选就用它；多于一个 → 报错并列出候选，让机器人再选一次

**拿不准怎么办**：不打断人。机器人按最高分选一个，在工单摘要里写明「我选了 X，因为 Y」，
派工包也带上这句话；人在看板上可以否决重派（`ticket_reassign` / 改工单的项目）。
派工包里的「为什么」比开单前问一句更省事，也不动主会话的节奏。

**一个项目都没有**：主会话里机器人会拿到 `bot_project_list` 的空列表，直接回人话：
「这台设备还没有项目，先在设置里加一个仓库目录再来找我。」引擎侧 `bot_ticket_create`
在没有池子时报 `no projects on this device`，让人看得懂。

**记进工单的东西不变**：工单仍然记 `project`（space id、基分支、checkout 模式），
所以事后能看出「这张单到底动了哪个仓库」。基分支默认 `main`。

## ④ Bot 专用工具

**已有（只有 Bot 主会话看得到）**：`bot_ticket_create`、`bot_ticket_update`、`bot_ticket_list`、
`bot_ticket_get`、`bot_project_list`、`bot_memory_remember`。

**通用工具（所有会话都有，机器人也拿得到）**：`create_chat`、
`list_chats`/`get_chat`/`read_chat`/`send_message`/`wait_for_turn`/
`interrupt_chat`/`respond_to_input`/`archive_chat`、`whoami`/`list_devices`/
`list_projects`/`list_harnesses`/`list_models`、`list_commands`/`list_terminals`/
`read_terminal`、`show_visual`/`show_image`/`wait_on_background`/`device_stats`。

`bot_ticket_list` 的每一行带 worker 会话 id（worker 在跑时），机器人拿它配
`read_chat` / `wait_for_turn` / `interrupt_chat` 就能看自己的工单跑到哪了——不用
再加一个「机器人视角的会话列表」。

**建议补**：

| 工具 | 为什么 | 缺了会怎样 |
| --- | --- | --- |
| `chat_watch` | 盯住某个 worker 会话，有新动静就回来 | 只能 `wait_for_turn` 等一轮结束或 `read_chat` 读快照，「守着一个会话」做不到 |
| `project_inspect` | 项目 README 摘要、最近提交、当前分支 | 只给路径和名字时，选项目只能靠猜 |
| `ticket_reassign` | 换项目重派 | 「自己选项目」选错了只能新开一张单 |
| `worker_stop` | 停掉某张单的 worker | 只能去会话里打断 |
| `memory_forget` | 删掉记错的记忆 | 只能新记一条相反的 |

**不建议给**：自己建/改 Bot 配置、原始终端命令执行（worker 已经能做，主会话不需要）。
改自己的人格与记忆**是给的**——主会话的 cwd 就是 Bot 目录，文件工具能直接改
`SOUL.md` / `MEMORY.md` / `memory/<主题>.md`，规矩写在 `.agents/skills/workspace/SKILL.md`，
人格块每轮指向它；`bot_memory_remember` 只是便捷写法。代价是人改过的内容可能被
机器人改掉，所以每条记忆行都带来源（`· from: owner` / `· from: topic`）。
