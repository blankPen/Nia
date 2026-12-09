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
- **Bot 的数据在 `~/.nia-staging/profiles/local/`**（`bots.sqlite3` 账本 + `bots/<folder>/` 目录），不在 `~/.nia`。
- 引擎日志：`~/.nia-staging/logs/nia-engine.log`。

### 走查用的二进制（2026-12-10 01:50 时的 dev 实例）

| 二进制 | 构建时间 | 备注 |
| --- | --- | --- |
| `apps/zgx/target/release/nia-zgx` | 01:43 | 含 `ae32cccb`（整条回复去重）、`75aa432f`（侧边栏 Bot 分组）及其之前的全部提交 |
| `target/debug/nia-engine` | 01:37 | 含 T11 RPC 面、Bot 列表 `send_replace` 修复、agent scope（`691f5fd1`） |
| dev app 进程 | 01:43:30 起 | 日志 `/tmp/nia-dev.log` |

重编后要更新这张表，别对着旧 build 讨论。重编命令：

```bash
cd apps/zgx && . ../../scripts/shared-target.sh && nia_use_target "$PWD" \
  && cargo build --offline --release --bin nia-zgx        # 桌面端，约 2.5 分钟
cd ../.. && . scripts/shared-target.sh && nia_use_target "$PWD" \
  && cargo build --offline -p nia --bin nia-engine        # 引擎（二进制属于 nia 包）
```

## 1. 建一个 Bot（向导六步）

1. 侧边栏点 **Bot** 那一行 → 右边是 Bot 页（标题「Bot」，页签「Bot / 看板 / 收件箱」）。
2. 点 **新建 Bot** → 弹出「新建 Bot · 1/6」。
3. 逐步：
   - 1/6 **它叫什么？** 填「代码管家」→ **继续**
   - 2/6 **它是做什么的？** 填「守住 relay 的测试是绿的。在工作树里干活，绝不在 main 上。」→ **继续**
   - 3/6 **用哪个智能体？** 选 Claude Code，模型可留空 → **继续**
   - 4/6 **哪些项目？** 勾一个（项目来自账号的 Nia Space；没有项目也能建，Bot 之后再绑）→ **继续**
   - 5/6 **一次跑几张？** 填 5 → **继续**
   - 6/6 **最后看一眼** → **建这个 Bot**
4. 期望：对话框关掉，列表里多一行「代码管家」，右边有「打开 / 设置」两个按钮。
5. 不对时看：向导的每一步高度固定（`BODY_H`），点「继续」没反应多半是旧版本；引擎日志里应有 `CreateBot` 的记录。

## 2. 打开 Bot 的主会话（人格注入）

1. 点这一行的 **打开** → 会话打开。
2. 期望：会话里 agent 的第一轮回答带着人格（说得出自己是干什么的、只写工作树）。
3. 不对时看：
   - 顶部红条（panic）→ 引擎日志/app 终端里的 `duplicate virtual list child key`；
   - 引擎日志 `rpc: refused an agent's call outside its scope` → Bot 工具没放行给这个会话。

## 3. 让 Bot 开一张工单

1. 在输入框里说：「帮我开一张工单：把 relay 的单元测试跑通并修好」，回车。
2. 期望：agent 调 `ticket_create` 工具（工具调用行显示 ticket_create），工单出现在 Bot 页的 **看板**。
3. 不对时看：引擎日志有没有 `refused an agent's call outside its scope`（有＝scope 还没修好）；app 终端里 MCP 工具的报错。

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
sqlite3 ~/.nia-staging/profiles/local/bots.sqlite3 \
  "select id,name,folder,harness,home_chat_id from bots; select count(*) from tickets;"
```
