# Nia 弹窗清单（Dialog / Sheet / 覆盖层）

NIA-120 盘点。范围：`apps/zgx/ui/screens/**`、`apps/zgx/ui/ds/**` 里所有模态弹窗（不含 `demos/`、`*_fixture.luau` 与旧模板 `templates/nia-v2`）。规范见 [`dialog-spec.md`](dialog-spec.md)。

## 结论摘要

- 全 App 的模态对话框都走同一个组件 `ds.Dialog`（`apps/zgx/ui/ds/dialog.luau`）：共 **55 处调用**，分布在 25 个文件。没有页面自己画遮罩/面板/foot。差异在**调用方往里塞的内容**：字段间距各写各的、两列用裸 `ui.row`、说明文字用 `ds.Text` caption 塞在内容区顶部、整表错误手写 `ds.Text tone="danger"` 或 `ds.Callout`、单行输入框不自动聚焦。
- 侧滑/底部面板走 `ds.Sheet`：1 处业务用法（插件授权 `screens/plugins/consent.luau:461`），另有 gallery 演示 2 处。
- 非对话框的模态覆盖层 2 个，直接用 `ui.modal`：命令面板 `ds/command_palette.luau:2248`、图片灯箱 `ds/lightbox.luau:1728`。它们不是“问一句话/填表单”的对话框，不纳入统一容器。
- 含输入控件的对话框 **25 个**（下表“字段”列非空）：其中 19 个已迁到 `ds.Form*`，6 个保留自定义内容（见下）。另有 1 个多步向导 `wizard` 无字段但 `body()` 自绘。
- 本次迁移：
  - **批次 1 · 容器（全部 55 处自动生效）**：`ds.Dialog` 头部-内容-底栏节奏从 24 统一到 16pt；底栏改为通栏发丝线 + 16pt 内边距（与 `ds.Sheet` 一致）；没有按钮的底栏不再渲染。所有调用方无需改代码即获得。
  - **批次 2 · 表单（19 处）**：迁移到 `ds.Form` / `ds.FormSection` / `ds.FormRow` / `ds.FormError`（`apps/zgx/ui/ds/form.luau`）：统一字段节奏 16/12；手写两列 → `FormRow`；内容区顶部 caption → `Dialog.body`；手写错误文本/Callout → `FormError`（`role="alert"`）；单行输入弹窗补 `autofocus`；占位符当标签的补上真 `label`。
  - **其余 36 处**：29 处是确认/危险确认/进度/配对码/只读结果等无字段弹窗，只随容器升级（批次1）；7 处保留自定义内容（`ticket_details` 结果详情、`wizard` 新建 Bot、`project_editor` 编辑项目、`sidebar` 移除项目、`sidebar` 休眠至、`appearance` 调整背景、`providers` 智能体设置），原因逐条列在下表。

## 批次 2 迁移明细（19 处）

| 文件:行号 | 弹窗 | 迁移前 | 迁移后 |
| --- | --- | --- | --- |
| `screens/bots/issues_tab.luau:188` | 人工确认交付（TextField PR 链接 + TextArea 说明） | `ui.column gap 8`，hint 当首行 caption，字段只有 placeholder，错误是一行 `ds.Text danger` | `body` 承载 hint；字段加 `label` + 首个 `autofocus`；错误 → `FormError`；`ds.Form` |
| `screens/bots/settings_tab.luau:1240` | 配置渠道（Checkbox + Select + TextField 等） | 顶部 caption + `ui.column gap 8` + 内层 `gap 8` + 裸 `ui.row` 双列 | caption → `body`；`ds.Form`；两组 → `ds.FormSection gap 12`；双列 → `ds.FormRow` |
| `screens/bots/settings_tab.luau:1753` | 原生前台（Select + TextField） | 顶部 caption + `ui.column` | caption → `body`；`ds.Form` |
| `screens/bots/settings_tab.luau:2153` | 事件上报策略（Select 多行） | 顶部 caption + `ui.column gap 8` | caption → `body`；`ds.Form gap 8`（紧凑多行） |
| `screens/bots/settings_tab.luau:2668` | 记忆（Select/Switch/TextArea/TextField） | 顶部 caption + `ui.column` | caption → `body`；`ds.Form` |
| `screens/bots/settings_tab.luau:2919` | Issue 执行（Select） | 顶部 hint + `ui.column` + 末尾 `ds.Text` hint | hint → `body`；`ds.Form` |
| `screens/panel/home.luau:693` | 添加/编辑操作（TextField + TextArea + 单选组 + Checkbox） | 裸 `ui.column gap 16`，分组标题是手写 `ui.text`，错误是 `ds.Text danger`，删除按钮夹在字段中间 | `ds.Form`；图标分组 → `ds.FormSection`（图标标签作为 title 槽位）；错误 → `FormError`（`id="panel-home-editor-problem"`）；删除按钮保留在表单末尾并写明原因 |
| `screens/plugins/page.luau:551` | 新建插件（TextField） | `ui.column` 里裸 TextField | `ds.Form` + `autofocus` |
| `screens/plugins/page.luau:575` | 安装插件（TextField + “选择文件…”按钮） | `ui.column` | `ds.Form gap 12`：`TextField`（`autofocus`）+ 按钮行 |
| `screens/scheduled/init.luau:1921` | 新建/编辑定时任务（Select/Switch/TextArea/TextField） | `ui.column gap 12`，项目/工作区手写 `ui.row` 双列，错误 `ds.Callout` | `ds.Form`；双列 → `ds.FormRow`；错误 → `FormError`（`title = scheduled.form.failed_title`，`message = form_error`） |
| `screens/settings/devices.luau:1090` | 修改 Relay 地址（TextField） | `ui.column` + 手写预留错误行 | `ds.Form`：字段保留自身 `error`（即时校验文案）；宿主拒绝原文 → `FormError`（与字段文案重复时抑制） |
| `screens/settings/mcp.luau:1157` | 自定义服务器（Checkbox/Segmented/Select/TextArea/TextField） | 裸 `ui.column gap 12`，三组各写一个 `ui.column`，底部 `ds.Reveal` 包错误行 | `ds.Form`；三组 → `ds.FormSection`（remote / oauth 自有客户端内外两层 / local）；错误 → `FormError`（`id="mcp-form-error"`） |
| `screens/settings/mcp.luau:1451` | 重命名账号（TextField） | `build` 返回裸 TextField | `build` 返回 `ds.Form { TextField … }` |
| `screens/templates/page.luau:506` | 安装模板（TextField + 选择文件按钮） | `ui.column` | `ds.Form gap 12` + `autofocus` + 按钮行 |
| `screens/templates/page.luau:558` | 新建模板（TextField） | `ui.column` 里裸 TextField | `ds.Form` + `autofocus` |
| `screens/themes/page.luau:377` | 重命名主题（TextField） | 裸 TextField | `ds.Form` + `autofocus` |
| `screens/shell/sidebar.luau:1924` | 重命名会话（TextField） | 裸 TextField | `ds.Form` + `autofocus` |
| `ds/provider_card.luau:1136` | 添加 API 密钥（Select + TextField） | `ui.column gap 16`（`id` 保留） | `Form.Form { id = …, … }` |
| `ds/provider_card.luau:1268` | 重命名 API 密钥（TextField） | `ui.column gap 16` | `Form.Form { id = …, … }` |

另：gallery 的 `demos/overlays.luau` 里 “Rename the chat” 演示包进 `ds.Form`，并新增 “Add a deployment target” 表单对话框演示（`FormSection` / `FormRow` / `FormError`，见截图）。

## 完整清单

“状态”列：**批次1** = 只随 `ds.Dialog` 容器升级（无表单布局要迁）；**批次2** = 已迁到 `ds.Form*`；**未迁** = 保持原内容写法并说明原因。行号是本次改完后的位置。

### 会话 / Bot

| 文件:行号 | 弹窗（中文标题） | 字段 | 状态 |
| --- | --- | --- | --- |
| `screens/bots/issues_tab.luau:188` | 人工确认交付 | TextField、TextArea | 批次2 |
| `screens/bots/settings_tab.luau:948` | 头像（内置头像网格 + 选择图片） | — | 批次1：选头像不是表单字段 |
| `screens/bots/settings_tab.luau:1240` | 配置渠道 | Checkbox、Select、TextField | 批次2 |
| `screens/bots/settings_tab.luau:1753` | 原生前台 | Select、TextField | 批次2 |
| `screens/bots/settings_tab.luau:2037` | 用量与费用（只读统计，`lg`） | — | 批次1：只读表格/统计 |
| `screens/bots/settings_tab.luau:2153` | 事件上报策略 | Select | 批次2 |
| `screens/bots/settings_tab.luau:2248` | 心跳设置（开关说明/选项） | — | 批次1：无输入控件 |
| `screens/bots/settings_tab.luau:2668` | 记忆（含内嵌的编辑/候选小表单） | Select、Switch、TextArea、TextField | 批次2（外层）；内嵌小表单保留各自按钮，属列表内编辑，后续可再收 |
| `screens/bots/settings_tab.luau:2919` | Issue 执行 | Select | 批次2 |
| `screens/bots/settings_tab.luau:3331` | 删掉这个 Bot？ | — | 批次1：危险确认 |
| `screens/bots/ticket_details.luau:137` | 结果详情 | TextArea、TextField（内嵌人工确认子流程） | 未迁：只读详情里嵌了一段带自己确认按钮的 mini-form；要迁需重排该子流程，留待后续 |
| `screens/bots/wizard.luau:221` | 新建 Bot（多步向导） | —（正文 `body()` 自绘） | 未迁：多步向导，容器已是 Dialog（批次1 生效）；没有通用 Stepper，后续再抽 |
| `screens/shell/sidebar.luau:1966` | 删掉这个 Bot？（侧栏） | — | 批次1：危险确认 |

### 会话 / 项目 / 文件

| 文件:行号 | 弹窗（中文标题） | 字段 | 状态 |
| --- | --- | --- | --- |
| `screens/files/init.luau:138` | 永久删除？ | — | 批次1：危险确认 |
| `screens/panel/home.luau:693` | 添加/编辑操作 | TextField、TextArea、Checkbox（+单选组） | 批次2 |
| `screens/panel/home.luau:749` | 删除操作？ | — | 批次1：危险确认 |
| `screens/panel/init.luau:2063` | 关闭此标签页？ | — | 批次1：确认 |
| `screens/shell/project_editor.luau:710` | 编辑项目 | Segmented（+图片拖放/悬停编辑区） | 未迁：图片编辑器有自定义 `on_file_hover/on_file_drop`，已用 16pt 节奏与 `role="alert"` 错误行；不是字段表单 |
| `screens/shell/sidebar.luau:1732` | 移除项目？ | Checkbox（同时删本地目录的选项） | 未迁：确认框带一个选项开关，不是表单；容器已升级 |
| `screens/shell/sidebar.luau:1834` | 删除会话？（确认，标题带会话名） | — | 批次1：危险确认 |
| `screens/shell/sidebar.luau:1870` | 休眠至 | DatePicker | 未迁：单控件快捷选择（确认型），不是字段表单 |
| `screens/shell/sidebar.luau:1924` | 重命名会话 | TextField | 批次2 |
| `screens/shell/updates.luau:674` | 全部更新？（版本列表 + 跳过） | — | 批次1：确认 + 列表，无字段 |

### 设置

| 文件:行号 | 弹窗（中文标题） | 字段 | 状态 |
| --- | --- | --- | --- |
| `screens/settings/add_agent.luau:521` | 要从 {device} 移除 {name} 吗？ | — | 批次1：确认 |
| `screens/settings/appearance.luau:185` | 调整背景 | Slider（+壁纸拖拽预览） | 未迁：壁纸预览/拖拽是特殊交互，不是字段表单 |
| `screens/settings/archived.luau:453` | 删除会话？ | — | 批次1：危险确认 |
| `screens/settings/archived.luau:478` | 删除所有已归档的会话？ | — | 批次1：危险确认 |
| `screens/settings/devices.luau:1090` | 修改 Relay 地址 | TextField | 批次2 |
| `screens/settings/devices.luau:1159` | 移除“{name}”？ | — | 批次1：危险确认 |
| `screens/settings/devices.luau:1176` | 撤销“{name}”的配对？ | — | 批次1：危险确认 |
| `screens/settings/mcp.luau:846` | 登录 {name}（等待/失败） | — | 批次1：进度/状态对话框 |
| `screens/settings/mcp.luau:1157` | 自定义服务器（添加/编辑） | Checkbox、Segmented、Select、TextArea、TextField | 批次2 |
| `screens/settings/mcp.luau:1353` | 移除 {name}？ | — | 批次1：危险确认 |
| `screens/settings/mcp.luau:1451` | 重命名账号 | TextField | 批次2 |
| `screens/settings/pairing_code.luau:105` | 本机匹配码 | —（自绘 6 位码） | 批次1：配对码展示，不是字段表单 |
| `screens/settings/pairing_code.luau:190` | 请输入另一台设备的匹配码 | —（自绘码输入） | 批次1：配对码专用输入，交互与普通 TextField 不同 |
| `screens/settings/projects.luau:618` | 扫描本地项目 | — | 批次1：扫描进度/结果 |
| `screens/settings/projects.luau:650` | 移除“{name}”？ | — | 批次1：危险确认 |
| `screens/settings/providers.luau:755` | 智能体设置 | Select、Switch、TextArea | 未迁：用 `ds.Settings.Row` 设置行布局（标签/说明/控件左右排），不是自上而下的表单；容器已升级 |
| `screens/settings/sign_in_terminal.luau:129` | 登录 {name}（终端/等待） | — | 批次1：等待/进度 |
| `screens/settings/workspaces.luau:1349` | 仍然删除这些工作区？ | — | 批次1：危险确认 |
| `screens/settings/workspaces.luau:1426` | 检查工作区 | — | 批次1：检查进度/结果 |

### 插件 / 模板 / 主题 / 定时任务 / 供应商卡片

| 文件:行号 | 弹窗（中文标题） | 字段 | 状态 |
| --- | --- | --- | --- |
| `screens/plugins/page.luau:528` | 移除此插件？ | — | 批次1：危险确认 |
| `screens/plugins/page.luau:551` | 新建插件 | TextField | 批次2 |
| `screens/plugins/page.luau:575` | 安装插件（在 {device} 上） | TextField（+选择文件按钮） | 批次2 |
| `screens/plugins/consent.luau:461` | 插件授权确认（`ds.Sheet`，不是 Dialog） | — | 未迁：是 Sheet 权限说明，不是表单；容器已是 `ds.Sheet` |
| `screens/scheduled/init.luau:1921` | 新建/编辑任务 | Select、Switch、TextArea、TextField | 批次2 |
| `screens/scheduled/init.luau:2115` | 删除这个定时任务？ | — | 批次1：危险确认 |
| `screens/templates/page.luau:506` | 安装模板 | TextField（+选择文件按钮） | 批次2 |
| `screens/templates/page.luau:542` | 删除此模板？ | — | 批次1：危险确认 |
| `screens/templates/page.luau:558` | 新建模板 | TextField | 批次2 |
| `screens/themes/page.luau:377` | 重命名主题 | TextField | 批次2 |
| `screens/themes/page.luau:398` | 要移除此主题吗？ | — | 批次1：危险确认 |
| `ds/provider_card.luau:1136` | 添加 API 密钥 | Select、TextField | 批次2 |
| `ds/provider_card.luau:1268` | 重命名 API 密钥 | TextField | 批次2 |
| `ds/provider_card.luau:1686` | 使用一次 Codex 重置？ | — | 批次1：确认/选择 |

### 非对话框覆盖层与演示（不在迁移范围）

| 文件:行号 | 是什么 | 说明 |
| --- | --- | --- |
| `ds/command_palette.luau:2248` | 命令面板（`ui.modal`） | 全屏搜索/跳转浮层，不是对话框；有自己的输入与列表键盘交互 |
| `ds/lightbox.luau:1728` | 图片灯箱（`ui.modal`） | 全屏看图浮层 |
| `demos/overlays.luau` | gallery “Overlays” 演示页 | 设计系统工作台；新增表单对话框演示，用于截图与人工核对 |
| `dialog_form_fixture.luau` | 单测/截图用独立 fixture | 表单对话框验收场景（见 `tests/dialog_form.test.luau`） |

## 统计

- `ds.Dialog` 调用：55（含 `ds/provider_card` 的 3 处组件内弹窗）；文件 25 个。
- 其中含输入控件（“字段”列非空）：25 处；批次 2 迁移 19 处；保留自定义内容的 6 处（ticket_details 结果详情、project_editor 编辑项目、sidebar 移除项目、sidebar 休眠至、appearance 调整背景、providers 智能体设置），均已在表中写明原因。
- 其余 30 处（29 个无字段弹窗 + wizard 多步向导）为确认/危险确认/进度/只读/专用输入/向导，随容器升级。
- `ds.Sheet`：1 处业务用法（插件授权）。

## 后续建议

1. `ticket_details` 的结果详情把人工确认子流程重排为 `ds.Form` + 单一 foot。
2. Bot 的 Memory 弹窗内嵌编辑/候选小表单与 `scheduled` 的内层 mini-form 可再抽成 `FormSection` 内嵌确认模式。
3. 新建 Bot 多步向导若继续增长，在 `Dialog` 之上加通用步骤头（步骤点/标题），不要复制 footer。
4. `ds.Settings.Row` 类设置面板若出现在弹窗里，可考虑一个 `FormSection` 变体支持左右排布，避免两套视觉语言。
