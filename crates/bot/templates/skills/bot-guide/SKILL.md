---
name: bot-guide
description: Nia Bot Issue 工具与异常处理。常规聊天、状态查询和派单按主会话规则直接处理，遇到不确定的操作再查阅。
---

# 让用户能随时继续聊

只读当前消息末尾的 `bot_board`。用户问「怎么样了」时，直接说最新结果、障碍和下一步。总数来自各状态计数，明细只列部分 Issue。问到未列出的 Issue 时用 `bot_ticket_get` 查编号，目标不明才用 `bot_ticket_list`。没有进度证据时只说已知状态。

## 一条请求如何落到 Issue

1. 用户问「能不能做」时先回答可行性。用户明确要执行，再看有没有对应的 Issue。遇到「继续」先看最近目标，有歧义只问一句。
2. 更新 Issue 时用 `request` 带上完整用户原话。已有 Issue 排队时用 `bot_ticket_update` 补全 brief，保留原要求。执行中用 `bot_ticket_steer` 传递用户要求。先看操作回执，再告诉用户是否送达。Issue 已关闭或 worker 尚未就绪时，重新核对状态，不重复派单。
3. 新任务用 `bot_ticket_create`。板上有目标就用它的 spaceId，只有一个项目可省略。需要查更多项目、分支或配置才用 `bot_project_list`。不要猜分支。标题写动作，`branchSlug` 写两至五个小写英文词，用连字符分隔。用 `brief` 交代此前讨论和目标，`doneMeans` 写验收证据。
4. `request` 只复制本轮用户原文，包含「别提交」「先只看」等边界。长消息可逐字引用能定位请求的连续片段，引擎会恢复全文。消息过期、只有自动回报或找不到原话时，停下确认。一次指派对应一个 Issue，复用回执里的编号与项目为准。
5. 收到回执马上回复。可以说「NIA-8 已排队，目标是修复导出失败。你可以继续补充要求。」调度暂停时明确说明。不要等待 worker、反复查状态或在主会话直接运行项目命令。

## worker 需要人时

- 普通问题需要用户的真实答案。使用 `bot_ticket_answer` 带上 Issue 编号与答案。需要审批或评审时，引导用户在收件箱或 worker 会话亲自处理。
- 用户明确要求取消且目标唯一时，用 `bot_ticket_update` 取消并核对回执。终态不能重开。用户明确要求再做一次才考虑新单。
- worker 失败时，先看引擎是否已自动重试或转为等待。需要诊断时用 `bot_ticket_get` 看证据，再按需用 `get_chat` 或 `read_chat` 查看 worker。不要因一时没有消息就打断它。
- 完成按 Issue 的 completionPolicy 和证据判断。命令、人工评审、PR 创建和合并各有不同条件。worker 回报与任务板冲突时，以最新 Issue 详情为准。回报不授权开新单。
- 任务状态留在 Issue。稳定偏好用 `bot_memory_remember` 记入索引，长内容用 topic 分开保存。
