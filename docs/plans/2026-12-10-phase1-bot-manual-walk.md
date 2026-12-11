# Bot 一期：桌面端手工走查清单

一期验收脚本（`docs/plans/2026-12-09-phase1-bot-core.md` §0.3）里需要眼睛的那一段。
每一步写清楚**点什么**、**期望看到什么**、**不对时看哪儿**。

## 0. 起 dev 版

```bash
cd apps/zgx
env NIA_DATA_DIR=/Users/pz/.nia NIA_IPC_PORT=28654 NIA_CACHE_ROOT=/Volumes/Data2/nia-cache \
  NIA_MANAGED_ENGINE=1 NIA_VERSION=3.4.0 NIA_APP_VERSION=3.4.0 \
  NIA_EDGE_URL=http://49.235.61.172:27641 \
  ./target/release/nia-zgx main
```

- app 自己起引擎：`target/debug/nia-engine`，端口 28871，数据目录 `~/.nia-staging`。
- **Bot 的数据在 `<数据目录>/workspace/`**（`bots.sqlite3` 账本 + `bots/<folder>/` 目录），不在 `~/.nia`。
  main 的本地优先改造把本地 scope 的 store_root 从 `profiles/local/` 挪到了 `workspace/`
  （`crates/engine/src/profile.rs` 的 `WORKSPACE_DIR`）：`profiles/local/` 下那份是旧路径的遗留。
- 引擎日志：`~/.nia-staging/logs/nia-engine.log`。

### 走查用的二进制（2026-12-11 01:00 时的 dev 实例）

| 二进制 | 构建时间 | 备注 |
| --- | --- | --- |
| `apps/zgx/target/release/nia-zgx` | 12-11 00:38 | 含 `574222bc` 及之前的全部提交（已合并 `origin/main`） |
| `target/debug/nia-engine` | 12-11 00:21 | 同上 |
| dev app 进程 | 12-11 00:42 起 | 端口 28873，数据 `~/.nia-staging-walk`，日志 `/tmp/walk-app.log` |

桌面端的 Luau 是热重载的（`apps/zgx/src/main.rs` 的 `ui_dir()` 在非安装版指向源码目录），
所以只改 `apps/zgx/ui/**` 不用重编；改了 `apps/zgx/src/**` 或 `crates/**` 才要重编。

重编后要更新这张表，别对着旧 build 讨论。重编命令：

```bash
cd apps/zgx && . ../../scripts/shared-target.sh && nia_use_target "$PWD" \
  && cargo build --offline --release --bin nia-zgx        # 桌面端，约 2.5 分钟
cd ../.. && . scripts/shared-target.sh && nia_use_target "$PWD" \
  && cargo build --offline -p nia --bin nia-engine        # 引擎（二进制属于 nia 包）
```

## 1. 建一个 Bot（一个弹窗）

1. 侧边栏点 **Bot** 那一行 → 右边是 Bot 页（标题「Bot」，页签「Bot / 看板 / 收件箱」）。
2. 点 **新建 Bot** → 弹出「新建 Bot」。
3. 填两项就够：
   - **名称** 填「代码管家」；
   - **它是谁，负责做什么** 填「守住 relay 的测试是绿的。在工作树里干活，绝不在 main 上。」
     （点 **模板** 可以挑一个现成的填进去）；
   - **智能体** 选 Claude Code（默认已是它），**电脑**写死「这台 Mac」。
4. 点 **创建**。
5. 期望：对话框关掉，列表里多一行「代码管家」，右边有「打开 / 设置」两个按钮。
6. 不对时看：引擎日志里应有 `CreateBot` 的记录；`bots.sqlite3` 里应有这一行。
   项目与并发不在这里问——项目由 Bot 自己挑（见 §3），并发默认 5，之后在设置页改。

## 1b. Bot 设置页

1. 列表里点 **设置** → 整页换成 Bot 设置（标题「‹ 代码管家 · 设置」，左上返回）。
2. 左边四组：**智能体**（智能体 / 权限 / 电脑 / 启用）、**事项**（同时跑的工单 / 同时开工单上限）、
   **灵魂与记忆**（人格即 `SOUL.md`、记忆条数）、**访问权限**（谁能找它 / 工具数）；
   最底一行红色的 **删掉这个 Bot**。
3. 改动即时保存；人格改完下一轮对话就生效（每轮重读 `SOUL.md`）。

## 2. 打开 Bot 的主会话（人格注入）

1. 点这一行的 **打开** → 会话打开。
2. 期望：会话里 agent 的第一轮回答带着人格（说得出自己是干什么的、只写工作树）。
3. 不对时看：
   - 顶部红条（panic）→ 引擎日志/app 终端里的 `duplicate virtual list child key`；
   - 引擎日志 `rpc: refused an agent's call outside its scope` → Bot 工具没放行给这个会话。

## 3. 让 Bot 开一张工单

1. 在输入框里说：「帮我开一张工单：把 relay 的单元测试跑通并修好」，回车。
2. 期望：agent 先调 `bot_project_list` 看有哪些项目，自己挑一个再调 `bot_ticket_create`
   （工具调用行显示这两个工具），工单出现在 Bot 页的 **看板**。
   派工包里会写明「我选了 X，因为 Y」——选错了就在看板上取消重派。
3. 不对时看：
   - 引擎日志有没有 `refused an agent's call outside its scope`（有＝scope 还没修好）；
   - `no projects on this device` / `this device has no projects yet`（这台机器一个项目都没有）；
   - app 终端里 MCP 工具的报错。

## 4. 看板（工单状态）

1. Bot 页 → **看板** 页签。
2. 期望：分组是「待办 / 进行中 / 等待你 / 已完成」；新工单先在「进行中」（worker 已经在跑），worker 跑完变成「已完成」。
3. 行上的按钮：**打开**（看 worker 的会话）、**重试**、**取消**。

## 5. 收件箱

1. Bot 页 → **收件箱** 页签。
2. 期望：worker 提问（要人确认、缺信息）时这里有一行，写着「是哪个 Bot · tk-N · 标题」和它在等什么；点开跳到 worker 的会话。
3. 没有提问时是「没有人在等你」。

## 6. 重启后还在

1. 退出 app（`Cmd+Q`），再按第 0 步起一次。
2. 期望：**Bot 列表里还有「代码管家」**（这正是 `watch` 通道那个 bug 修掉前会空的地方）；人格与记忆还在。

## 引擎侧的自查（不用屏幕）

```bash
sqlite3 ~/.nia-staging/workspace/bots.sqlite3 \
  "select id,name,folder,harness,home_chat_id from bots; select count(*) from tickets;"
```

## 走查结果（2026-12-11，合并 main 之后）

合并 `origin/main` 后重编引擎与桌面端，在**隔离的** dev 实例上重新走了一遍
（端口 28873、数据目录 `~/.nia-staging-walk`，不占 28871／28654）：

```bash
cd apps/zgx && NIA_ZGX_ENGINE_PORT=28873 NIA_ZGX_ENGINE_DATA="$HOME/.nia-staging-walk" \
  NIA_ZGX_ENGINE_BIN=<仓库>/target/debug/nia-engine ./target/release/nia-zgx main
```

| 步骤 | 结果 | 证据 |
| --- | --- | --- |
| 0 起隔离实例 | 过 | app 自己起引擎，`nia-zgx: engine: connected`；引擎打的是 `~/.nia-staging-walk/workspace/bots.sqlite3`（**main 的新 store_root 生效**，旧数据被采纳） |
| 1 建 Bot 弹窗 | 过（补走，见下节） | 侧边栏 Bots 区的「+」→ 单弹窗 → 填名字「临时验收」→ 创建 → 侧边栏多出第三张卡，主会话自动打开 |
| 1b Bot 设置页 | 过（补走，见下节） | 右栏「设置」页四组齐全；最小宽度下卡片与行不折行、灵魂编辑框有边距 |
| 2 主会话 | 过 | 打开就是「走查管家」的主会话，历史、工单回报卡片都在；侧边栏与顶栏都不给关 |
| 3 开单 | 未重开（复用 12-10 的 tk-1） | 账本里 `tk-1` 仍是 `done`，见下「看板」 |
| 4 看板 | 过 | `工单` → 看板：「完成」组 1 条 `tk-1 · 在 README.md 末尾追加一行 hello from the bot`，行尾「打开」 |
| 5 收件箱 | 过（空态） | 「没有人在等你／工人有问题了要问时，会出现在这里。」 |
| 6 重启后还在 | 过 | 这条实例本身就是**新进程 + 新引擎**读旧数据目录：两个 Bot（代码管家／走查管家）与 tk-1 全在，说明 `workspace/` 采纳与重启持久化都没问题 |

没走到的两步（新建 Bot 弹窗、Bot 设置面板）原因只有一个：走查途中 macOS 锁屏，
`IOConsoleLocked=Yes`，cua-driver 对锁屏期间的窗口一律拒绝输入（不是 app 的问题）。
解锁后按 §1／§1b 补走那两屏即可，其余结论不受影响。

## 走查结果（2026-12-11 补走 §1／§1b，在日常用的 dev app 上）

解锁后用 cua-driver 在 bot-phase1 的 dev app（`target/release/nia-zgx main`，引擎在 28871、
数据 `~/.nia-staging`）上把 §1 与 §1b 真点了一遍。截图存在 `/tmp/walk-shots/`（不入库，
见下面「截图」一节）。Luau 侧是热重载的，所以这几屏看到的就是当前源码。

| 步骤 | 结果 | 证据 |
| --- | --- | --- |
| 1 新建 Bot 向导 | 过 | 侧边栏 Bots 区（`screens/bots/section.luau`）行尾的「+」→ 弹「新建 Bot」单弹窗：名字、「它是谁，负责做什么」、智能体（Claude Code）、电脑（这台 Mac）、模板；填名字「临时验收」→ 创建 → 对话框关掉，侧边栏多出第三张卡「临时验收」，并自动打开它的主会话（首条 agent 消息自报文件夹 `~/.nia-staging/workspace/bots/lin-shi-yan-shou/`）。**六步能走完、最后建出 Bot** |
| 1b 设置页（宽） | 过 | 右栏「设置」页：卡片（36pt 图标 + 名字）、智能体 / 计划 / 事项 / 灵魂与记忆 / 访问权限 / 通知六组、底部红色「删掉这个 Bot」 |
| 1b 设置页（最小宽 760） | 过（三处毛病都已修） | 卡片名字单行渐隐、头像与名字同行齐平（`181d7fb4`）；四组控件都留在名字那一行；灵魂编辑区展开后四边留白（`08-soul-editor-tall.png`）。回归用例 `bots_settings.test.luau` 的「at its least width the card and its rows hold」在 360 宽下钉住这三条 |
| 删除一个 Bot | 过 | 走完 §1 建的「临时验收」经右栏「删掉这个 Bot」→ 确认框「删掉这个 Bot？」→「删除」→ 无报错，账本里这一行没了、`workspace/bots/lin-shi-yan-shou/` 目录也删了（之前 `ds/dialog.luau` 只收函数、Bot 两处传 State，点确认会报 `attempt to call a State value`，已由 `56cf5761` 修掉） |
| 删除一个 Bot（关窗） | 过（2026-12-11 修好并复验） | 删掉之后它的主会话窗口一并关掉：标题栏回到「无项目 / 新会话」（`route.new_chat()`），侧边栏那张卡消失，右栏它的「设置」页签也关掉（`008bfbc9`）。做法：`split.luau` 的 `M.forget(id)` 把 chat 从它所在的 tab 摘掉（只剩它时整个 tab 关），`account/bots.luau` 的 `M.gone(chat_id)` 负责先回新建会话页、再摘 tab、再关面板页签，侧边栏菜单与设置页两条删除路径都接上 |
| 设置页「事项」说明 | 过（2026-12-11 修好并复验） | 窗口压到最小宽 760（面板贴 360）后，「同时最多跑几张工单。每张都有自己的工作树。」与「最多几张工单开着；到了就不再接新的。」都折成两行、止于下拉框左缘，不再被切（`008bfbc9`） |

### 新发现（第一条已修，其余只记）

1. **「事项」两行的说明文字被右侧下拉框切掉**（**已修**，`008bfbc9`）。窗口压到最小宽
   （面板贴 360）时，「同时最多跑几张工单。每张都」「最多几张工单开着；到了就不」被硬截断。
   根子在 `apps/zgx/ui/ds/settings.luau` 的 `M.Row`：名称行与它的说明按内容宽度排，控件是
   同一条 flex 行里的另一个兄弟，所以说明能伸到控件底下。现在名称行与 byline 都 `w_full`
   （宽度 = 行宽 − 控件宽 − 间距，长名字在控件前渐隐），截断行的说明改成
   `ui.text { w_full, wrap, lines = 2 }`：在控件留给它的宽度里排，一行放不下折第二行、最多两行。
   回归用例在 `apps/zgx/ui/tests/bots_settings.test.luau`（「a row's line under its name keeps
   out of its control's way」，360 宽下断言说明的右缘 ≤ 控件左缘且在面板内）。
   注意 `M.truncated_row_h` 仍按一行算行高（`screens/settings/archived.luau` 的定高列表在用），
   那里描述是「项目 · 设备」，窄窗外也放得下一行。
2. 面板内容比视口高时，面板自身不滚（要用侧边栏滚轮才动）—— 这条**不成立**，是先前
   截图时把坐标落在面板外的空白处，重走一遍后能正常滚。

上面这两处（说明不再被切、删 Bot 关掉会话窗口）是在**隔离实例**上复验的：端口 28874、
数据 `~/.nia-staging-walk`（不占 28871／28654，也不动别人 worktree 的 dev app），
删的是一个临时建的 Bot「临时删窗」，删完账本与 `workspace/bots/` 下都没有它了。

## 待办

- **`shell_fixture` 加 `bots.call` 的桩**（fixture 改造，先把界面做完再说）。原因：想给
  「删掉 Bot 后关掉它的会话窗口」写一条 Luau 用例时够不着 —— 测试文件里
  `require("@account/bots")` 会炸在 `ui/shared`（模块顶层就用 `ui`，测试上下文没有 `ui`），
  而 `apps/zgx/ui/shell_fixture.luau` 没有 `bots.call` 这个 host action 可桩，
  所以点「删除」走不到真回调。要么给 fixture 加 `bots.call` 的桩，要么让 `account/bots`
  的 store 改成惰性取用，两条都属 fixture／模块加载的改造，这一轮没做，删掉用例而不是留假覆盖。

## 遗留：四个没人用的记忆文件设施（下轮处理）

`crates/bot/src/files.rs` 里还有四处建了却没人用的东西。**2026-12-11 决定暂时留着、先记在这里**，
清理单独做一次提交，不跟别的改动混。

| 东西 | 本来的用途 | 怎么变成没人用的 |
| --- | --- | --- |
| `home/` 目录 + `home_dir()` | `d411a2a9`（T6）里主会话的 cwd 就是它，「主会话唯一能写的地方」 | `02a308f0` 把 cwd 改成 Bot 根目录（`files.root()`），好让 Agent 直接改自己的 `SOUL.md`／`MEMORY.md`。`home_dir()` 全仓只剩 `files.rs` 自己引用 |
| `append_history()` / `history()` / `memory/history.jsonl` | `df40ff25`（T2）照 Orca：每次记忆变更记「谁、何时、改了什么」，供夜间整理与一键 Undo | **从第一天起就是空的** —— T2 那个提交里 `append_history()` 只有定义和单测调用，`remember()` 从来没调过它 |
| `memory/archive.md` + `archive_path()` | 同上：夜间整理把淘汰的行从 `MEMORY.md` 迁出去 | 夜间整理（`2026-12-09-bot-capabilities.md` §8.5）没做，一期只做了「写入 + 注入」这一半。`topic_files()` 里专门排除 `archive`，免得被当主题读 |
| `MAX_MEMORY_TOPICS`（=100） | 限制 topic 文件个数 | `remember_in_topic()` 从来没查过它 |

- **共性是「Orca 的完整形态里那一半没做」**：整理、淘汰、撤销是一套，一期没做，配套的存储就空了。
  另外 `home/` 不一样，它是被 `02a308f0` 的设计变更降级的。
- **这一轮的记忆简化让 `history.jsonl` 更没法救**：`MEMORY.md` 现在允许人和 Agent 直接手改
  （`remember()` 也从「整份重写」改成「插一行」了），引擎根本不知道手改了什么，就算把
  `append_history` 接回去也记不全。**一期不做变更审计**是有意的取舍；要做就得换做法（比如按
  文件 mtime + 整文件快照），不是把 Orca 那套照抄回来。
- **建议的清法**：`append_history` / `history` / `history_path` / `archive_path` /
  `MAX_MEMORY_TOPICS` 全删（纯预留，从没跑过，二期真要做夜间整理时按 Nia 的形态重写更干净）；
  `home/` 留着 —— cwd 就是根目录，它正好是根下现成的临时文件落点，
  `.agents/skills/workspace/SKILL.md` 里也写了「临时文件放这儿」，清了得连手册一起改。
  顺手把模块注释里两处 `(reserved, not written yet)` 去掉。

## 走查结果（2026-12-10，dev 版）

屏幕解锁后按上面各节走过一遍，另有五条引擎侧集成用例（`crates/engine/tests/bot_*.rs`）
把不看界面的部分钉住。结论：**机制全通，界面有四处不顺**（下面「没过 / 不顺」一节）。

### 过了的

| 步骤 | 证据 |
| --- | --- |
| 建 Bot（当时的六步向导） | 列表出现「走查管家」；`bots.sqlite3` 里 `bot_01M9EQ69…｜走查管家｜zou-cha-guan-jia｜claude-code`；目录 `bots/zou-cha-guan-jia/` 下 `SOUL.md`／`MEMORY.md`／`memory/`／`home/` 齐全 |
| 主会话人格注入 | 主会话 journal 里 agent 自述「Also SOUL.md is given」；改 `SOUL.md` 后下一轮读到新的 |
| Bot 的 MCP 工具可见可用 | agent 自己调 `bot_project_list`／`bot_ticket_list` 都拿到 schema 与结果（普通会话调 `GetBot` 仍被拒） |
| 记忆往返 | `bot_memory_remember{text,topic:"relay-pairing"}` 回 `{"stored":true}`，落 `memory/relay-pairing.md`；记忆检索直接读 `memory/relay-pairing.md` 命中 |
| 开单 → 派工 → 完成 | `bot_ticket_create` 后账本 `tk-1` 走 `created → todo → running → dispatched → done`；worktree 落在 `~/.nia/worktrees/target/tk-1-zai-readme-md-mo-wei-zhui-jia-yi`，分支 `nia/tk-1-zai-readme-md-mo-wei-zhui-jia-yi`，worker 提交 `8fd1207b README：末尾追加一行 hello from the bot`；走查完 worktree 与分支已删 |
| 看板 | 空态「还没有工单 / 告诉 Bot 你想做什么…」正常 |
| 重启后还在 | 重启 dev app 后 Bot 列表里两个 Bot 都在，人格摘要也在 |
| 引擎侧五条用例 | `bot_dispatch`（真派工：worktree／分支／worker cwd／派工包／Done／主会话回报）、`bot_inbox`（worker 提问 → waiting → 回答 → Done）、`bot_restart`（重启后 Bot／记忆／人格还在）、`bot_scope`（工具只对 Bot 主会话开放）、`bot_ledger`（建 Bot 落盘与记忆） |

### 没过 / 不顺（走查中发现，已修的标「已修」）

1. **向导第 3 步点「继续」没反应**（已修）：对话框高度随步骤变化后，按钮中心落在滞后的命中区里。
   现在向导整个换成单弹窗（见 §1），这条路径不再存在。
2. **点开 Bot 主会话时 app panic**（已修）：`duplicate virtual list child key` —— 引擎文档里同 id 的
   两个 part 让整条回复的行撞了 key。`ae32cccb` 在整条回复这一层也去重，重编后日志 0 次。
3. **重启后 Bot 列表是空的**（已修）：`BotHost::notify()` 用 `watch::send`，没人订阅时不留值。
   改 `send_replace`（`e3ae4de0`）。
4. **Bot 的 MCP 工具被引擎拒**（已修）：`agent_allowed` 白名单 + 引擎侧按调用者判定
   「是不是 Bot 自己的主会话」（`691f5fd1`）。
5. **带 topic 的记忆不进下一轮 prompt**（**已修**）：`bot_memory_remember{topic}` 原先只写
   `memory/<topic>.md`，而人格注入只读 `MEMORY.md` 前 200 行。
   现象：`memory/<topic>.md` 里能读到，下一轮对话里 agent 却不知道。
   现在写主题文件的同时会在 `MEMORY.md` 顶部留一行指针（`… → memory/<topic>.md`），
   指针进 prompt，Agent 知道去哪儿读细节。
6. **侧边栏点「当前正在看的那个会话」不跳转**：route 的 held chat 已经是它，`open_session` 判定
   无需跳转。看起来像没反应，实际是对的；点别的会话正常。

### 截图

走查过程的截图（`01-dev-app-bot-chat.png` … `07-bots-list-created.png`）拍的是**六步向导那版界面**，
单弹窗重排后已过时，因此没有进仓库，也没留 `.gitignore` 条目（目录已删）。要看界面请按本文
§1／§1b 在 dev 版里走一遍；需要留证据时再拍。

2026-12-11 补走 §1／§1b 的截图在 `/tmp/walk-shots/`（`01-wizard-empty.png` 起的 20 张，
含最小宽下的裁切放大件），同样不入库；仓库里不放图片。

## 与方案的三处偏差

一期实现与 `2026-12-09-phase1-bot-core.md` / `2026-12-09-bot-capabilities.md` 有三处
有意不一致，另外三处小增补记在末尾。

### 1. 桌面端的入口：侧边栏一行，不是 Settings 里的一页

- **方案**：§6 说 Bots 是一个设置区块（`screens/settings/bots.luau`，`add(bots, "bot", "Devices")`），
  Bot 页从设置里进。
- **我们**：主要入口是**侧边栏的一行「Bot」**（`screens/shell/sidebar.luau` 的 `sidebar_pages`），
  点开在聊天区的位置显示 Bots 页（`/bots/:tab`）；设置里那一页也留着（Devices → Bots），
  它是同一个 `list.view()`，作为「设置里找得到」的兜底。
- **为什么**：Bot 的会话（主会话与 worker 会话）都要在侧边栏里跟普通会话并排出现，
  并按 Bot 分组；入口与分组放在一起，才说得清「这些会话是谁的」。设置页只覆盖在聊天
  之上、没有侧边栏，进得去出不来一个会话。
- **二期**：若飞书等渠道接进来，「Bot 设置」可能需要独立窗口（现在的 `ds.Sheet` 只够一期字段）。

### 2. memory：没有检索，也没有旁路索引——Bot 自己读文件

- **方案**：§4 说记忆检索走账本里的 `memory_index` + `memory_fts`（FTS5）检索。
- **我们**：账本里**不存记忆**。`memory_index` / `memory_fts` 两张表连同
  `rebuild_memory_index()` / `search_memory()` 一起删了，`bot_memory_recall` 工具也删了。
  记忆就是文件：`MEMORY.md` 一行一条事实（最新在最上，最多 200 行进 prompt），
  `memory/<主题>.md` 放细节。
- **为什么**：FTS 的代价在**维护**（每次记住/淘汰/手改文件都要重建索引，而文件才是真相，
  人在编辑器里改过之后索引就漂了）。索引建了没人填、也没人查，是纯负债。更要紧的是
  检索工具这条路本身走不通——调研里量过：给模型一个「自己去搜记忆」的工具，它几乎
  不用（实测 1360 轮真实使用里只搜了 7 次）；自动注入比让模型自己调工具可靠得多。
  一期的注入面就是「`MEMORY.md` 前 200 行 + 指针」，够用。
- **怎么记**：Agent 用文件工具直接改 `MEMORY.md` / `memory/<主题>.md` / `SOUL.md`
  （主会话的 cwd 就是 Bot 目录，可写根也是它），规矩写在 Bot 目录里的
  `.agents/skills/workspace/SKILL.md`，人格块每轮指向它。`bot_memory_remember` 保留为便捷写法，
  带 `topic` 时写进主题文件并在 `MEMORY.md` 顶部留一行指针。
- **二期/三期**：夜间整理与 Undo 落地时再谈检索；那时若要召回，也是让 Agent 读文件，
  不一定需要索引。

### 3. folder slug：中文走拼音转写，不是 ASCII-only 归一化

- **方案**：`2026-12-09-bot-capabilities.md` §7.10 的 `botFolderName` 规则是
  NFKD → 小写 → 非字母数字转 `-` → 截 40 → 撞名加后缀。
- **我们**：`crates/bot/src/ids.rs` 的 `folder_slug()` 在这条规则上多一步——汉字先用
  仓库既有的 `pinyin`（`pinyin.plain()`）转写再落 `-`，即「代码管家」→ `dai-ma-guan-jia`；
  纯 ASCII-only 的实现会把中文名整条抹成空串。另有 Windows 保留名（con/prn/aux/nul…）
  追加 `-bot`、空结果回 `bot`、撞名加 `-2`/`-3`。
- **为什么**：目录名要人能读、要在 shell 里打得出来、要在 macOS/Linux/Windows 三处都安全；
  仓库里分支名的中文处理（`crates/engine/src/repos.rs` 的 `slug_fragment`）本来就是
  这个约定，Bot 的目录名跟着它走，用户不会有第二套心智模型。
- **二期**：拿不到 Orca 的 `bot-folder-name.js` 源码（`~/orca` 不是那个 Orca），
  若日后对齐到它的 CJK 处理，只改 `folder_slug` 一处；已有 Bot 的 folder 不改名
  （改目录要迁移，属于不可逆操作）。

### 三处小增补（不改语义）

- `GetBot` 多回 `soulText` / `memoryFiles` / `memoryLines`：设置页要编辑 SOUL.md（它是文件不是
  账本行）并显示记忆条数；少了它们，界面得为「读文件」再开一个方法。
- 新建弹窗不问项目：项目由 Bot 按语义自己挑（见 `2026-12-10-bot-ux-rework.md` 的项目池一节），
  所以 `CreateBot` 的 `projects` 可以为空；`CreateTicket` 时引擎按池子解析项目名。
- `UpdateBot` 接受 `harness` / `model`：设置页能改智能体；坏名字直接报
  `no such agent: <名字>`，不落库。
