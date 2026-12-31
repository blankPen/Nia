---
name: feedback
description: 通过本机 GitHub CLI 查重并创建 Nia 错误反馈 Issue。用于自动错误上报或用户显式调用 /feedback。
---

# 用本机 `gh` CLI 提交 Nia 错误反馈

这个 skill 只做一件事：把已经脱敏、已经整理好的错误报告提交到目标 GitHub 仓库的 Issue。你是 Nia 引擎在后台直接调用的独立智能体运行（不是用户的 Nia 会话），目标仓库、Issue 标题和正文由提示词给出。

## 必须遵守

- 只使用本机已登录的 `gh` CLI 的 issue 命令：`gh issue list`、`gh issue view`、`gh issue create`、`gh label list`。
- 禁止使用 `curl`、`wget`、`gh api`、Python/Node 脚本或任何直接调用 GitHub REST API、GraphQL API、Webhook、上报地址的方式。
- 不读取、不输出、不写入 GitHub token；直接使用 `gh` 自己的登录态。如果 `gh auth status` 失败，停止并说明原因。
- 只使用提示词 JSON 中的 `title` 和 `body` 作为 Issue 标题和正文，不润色、不扩写、不追加原始日志、提示词、工具输出、图片、本机路径、密钥、会话 ID 或其他标识。
- 不修改项目仓库、不创建 git commit、不切分支。工作目录是 Nia 的临时反馈目录，可在这里写临时 body 文件，完成后删除。
- 不向用户确认。自动反馈流程收到指令后直接执行。
- 如果创建了 Issue，最终回复只输出 Issue 的完整链接：

  `https://github.com/<owner>/<repo>/issues/<number>`

  如果复用了已有 Issue，也输出该已有 Issue 的完整链接。如果失败，明确说明失败原因，不要伪造链接。

## 流程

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