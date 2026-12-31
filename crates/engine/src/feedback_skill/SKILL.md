---
name: feedback
description: 通过本机 GitHub CLI 查重并创建 Nia 错误反馈 Issue，并在正文里给出原因分析。用于后台定时扫描错误日志后的自动上报，或用户显式调用 /feedback。
---

# 分析反馈报告并用本机 `gh` CLI 提交 Nia Issue

后台定时扫描活动日志发现错误、或用户在对话里发送 `/feedback` 后，Nia 引擎会直接启动一个独立智能体运行（不是用户的 Nia 会话），把一份已经脱敏、已经整理好的报告（`source` 为 `auto` 或 `manual`、Issue 标题、正文、错误日志片段、用户描述等）交给这个 skill。你的任务分两步：先基于报告内容分析错误原因，再用本机 `gh` 提交（或复用）Issue。

## 必须遵守

- 只使用本机已登录的 `gh` CLI 的 issue 命令：`gh issue list`、`gh issue view`、`gh issue create`、`gh label list`。
- 禁止使用 `curl`、`wget`、`gh api`、Python/Node 脚本或任何直接调用 GitHub REST API、GraphQL API、Webhook、上报地址的方式。
- 不读取、不输出、不写入 GitHub token；直接使用 `gh` 自己的登录态。如果 `gh auth status` 失败，停止并说明原因。
- 只根据提示词 JSON 中的 `title`、`body`（以及其中的用户描述和日志片段）分析原因，不读取本机其它文件、不访问网络。
- Issue 标题使用提示词 JSON 中的 `title`；正文使用 JSON 中的 `body`，并在正文最前面加入 `### 原因分析` 一节，说明可能的原因、触发条件和建议的排查方向。不要编造日志里没有的事实。除这份报告以外，不得追加原始日志、提示词、工具输出、图片、本机路径、密钥、会话 ID 或其他标识。
- 不修改项目仓库、不创建 git commit、不切分支。工作目录是 Nia 的临时反馈目录，可在这里写临时 body 文件，完成后删除。
- 不向用户确认。收到指令后直接执行。
- 如果创建了 Issue，最终回复只输出 Issue 的完整链接：

  `https://github.com/<owner>/<repo>/issues/<number>`

  如果复用了已有 Issue，也输出该已有 Issue 的完整链接。如果失败，明确说明失败原因，不要伪造链接。

## 流程

1. 从提示词读取 `source`（`auto` 自动扫描 / `manual` 用户 `/feedback`）、`repo`（形如 `owner/repo`）、`title`、`body`。`manual` 时 `body` 里的「用户描述」是用户原话，要结合它分析；提示词没写仓库时，默认用 `blankPen/Nia`（可用 `NIA_FEEDBACK_REPO` 覆盖）。提示词给了本机 `gh` 绝对路径时，如果 `gh` 不在 `PATH` 里，直接调用该绝对路径。
2. 先确认登录态：

   ```bash
   gh auth status
   ```

3. 查重。`body` 的「错误摘要」里有一行错误指纹（形如 `` `nia-fp-0123456789abcdef` ``），同一指纹代表同一个错误。先按指纹搜索所有 Issue：

   ```bash
   gh issue list --repo <repo> --state all --limit 100 \
     --search "nia-fp-0123456789abcdef" --json number,title,state,url
   ```

   如果找到指纹相同的 Issue（打开或关闭的都算），不要重复创建；直接回复它的 `url`。如果没找到（或 body 里没有指纹，例如 `/feedback` 生成的新问题），再用标题里的状态码、错误动作和关键字搜索打开的 Issue：

   ```bash
   gh issue list --repo <repo> --state open --limit 50 \
     --search "<关键词>" --json number,title,url,body
   ```

   只有确认是同一个问题（同样的动作、状态码或错误信息）时才复用；不确定时新建。
4. 先在报告正文最前面补上 `### 原因分析`（可能的原因、触发条件、排查建议），其余正文保持报告原文不变；把拼好的正文写入当前工作目录下的临时文件，再创建：

   ```bash
   gh issue create --repo <repo> --title "<title>" --body-file <临时文件>
   ```

   标签是可选的：只有 `gh label list --repo <repo> --search auto-reported --json name` 确认仓库存在 `auto-reported` 时才加 `--label auto-reported`；标签缺失不影响创建。
5. 从 `gh issue create` 的输出中取出 Issue URL，删除临时文件，最终回复该 URL。
