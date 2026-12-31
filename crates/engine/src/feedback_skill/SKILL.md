---
name: feedback
description: 分析 Nia 本机活动日志，通过本机 GitHub CLI 查重并创建 Nia 错误反馈 Issue。用于后台日志扫描工单或用户显式调用 /feedback。
---

# 用本机 `gh` CLI 提交 Nia 错误反馈

这个 skill 只做一件事：整理脱敏后的错误报告，提交到目标 GitHub 仓库的 Issue。你有两种入口：

- **后台日志扫描工单**：提示词直接给出已脱敏的报告 JSON（含 `title`、`body`、错误指纹），按下面的流程查重并提交即可。
- **用户主动 `/feedback [说明]`**：提示词给出本机活动日志目录（`logs/activity/activity-*.jsonl`）、用户描述与目标仓库。你需要先只读查看最近的日志，找到与用户描述最相关的错误，整理成脱敏报告和错误指纹，再按同样流程查重并提交。

## 必须遵守

- 只使用本机已登录的 `gh` CLI 的 issue 命令：`gh issue list`、`gh issue view`、`gh issue create`、`gh label list`。
- 禁止使用 `curl`、`wget`、`gh api`、Python/Node 脚本或任何直接调用 GitHub REST API、GraphQL API、Webhook、上报地址的方式。
- 不读取、不输出、不写入 GitHub token；直接使用 `gh` 自己的登录态。如果 `gh auth status` 失败，停止并说明原因。
- 只把脱敏后的诊断字段写进 Issue：错误动作、HTTP 状态码、脱敏后的错误信息（含 panic 位置与堆栈）、按顺序排列的诊断步骤、运行环境与错误指纹 `nia-fp-<16位十六进制>`。不要写入消息原文、用户描述原文、提示词、工具输出、图片、本机路径、密钥、会话 ID 或其他标识。
- 不修改项目仓库、不创建 git commit、不切分支、不开 PR。可在临时目录写临时 body 文件，完成后删除。
- 不向用户确认。收到指令后直接执行。
- 如果创建了 Issue，最终回复只输出 Issue 的完整链接：

  `https://github.com/<owner>/<repo>/issues/<number>`

  如果复用了已有 Issue，也输出该已有 Issue 的完整链接。如果失败，明确说明失败原因，不要伪造链接。

## 流程

### A. 后台扫描工单（提示词给了报告 JSON）

1. 从提示词读取 `repo`（形如 `owner/repo`）、`title`、`body`。提示词没写仓库时，默认用 `blankPen/Nia`（可用 `NIA_FEEDBACK_REPO` 覆盖）。提示词给了本机 `gh` 绝对路径时，如果 `gh` 不在 `PATH` 里，直接调用该绝对路径。
2. 先确认登录态：

   ```bash
   gh auth status
   ```

3. 查重。`body` 的「错误摘要」里有一行错误指纹（形如 `` `nia-fp-0123456789abcdef` ``），同一指纹代表同一个错误。先按指纹搜索所有 Issue：

   ```bash
   gh issue list --repo <repo> --state all --limit 100 \
     --search "nia-fp-0123456789abcdef" --json number,title,state,url
   ```

   如果找到指纹相同的 Issue（打开或关闭的都算），不要重复创建；直接回复它的 `url`。如果没找到（或 body 里没有指纹），再用标题里的状态码、错误动作和关键字搜索打开的 Issue：

   ```bash
   gh issue list --repo <repo> --state open --limit 50 \
     --search "<关键词>" --json number,title,url,body
   ```

   只有确认是同一个错误（同样的动作、状态码或错误信息）时才复用；不确定时新建。
4. 没有重复时创建新 Issue。把提示词给出的 `body` 原样写入当前工作目录下的临时文件，再创建：

   ```bash
   gh issue create --repo <repo> --title "<title>" --body-file <临时文件>
   ```

   标签是可选的：只有 `gh label list --repo <repo> --search auto-reported --json name` 确认仓库存在 `auto-reported` 时才加 `--label auto-reported`；标签缺失不影响创建。

5. 从 `gh issue create` 的输出中取出 Issue URL，删除临时文件，最终回复该 URL。

### B. 用户主动 `/feedback`（提示词给了日志目录与用户描述）

1. 读取提示词里的本机活动日志目录（通常形如 `{data_dir}/logs/activity/`，文件为 `activity-YYYY-MM-DD.jsonl`，每行一个 JSON 事件）。只读最近几天的日志；优先按时间倒序看 `level: "error"`、`ok: false`（特别是 `code` 为 5xx）的事件，也可以按用户描述里的关键词搜索 `action`、`summary`、`error`。
2. 结合用户描述定位最可能的 1 个错误问题。只依据日志中真实存在的事件，不要编造堆栈或原因；若找不到相关错误，直接说明「日志里没有找到对应错误」，不要创建空 Issue。
3. 把定位到的事件整理成脱敏报告 JSON：`title` 形如「摘要：错误首行（HTTP 状态码）」，`body` 包含错误摘要、错误信息（先脱敏：把 `/Users/...` 等本机路径、Bearer/token/`sk-`/`ghp_` 等凭据替换为 `<redacted>`）、日志片段（只保留同 trace 的诊断步骤摘要）、运行环境与错误指纹 `nia-fp-<16位十六进制>`（对事件 category、action、code、错误首行做稳定哈希）。不要原样粘贴整段用户输入。
4. 按上面模块 A 的第 1–5 步，用本机 `gh` CLI 查重、创建或复用 Issue，并只回复 Issue 完整链接。
