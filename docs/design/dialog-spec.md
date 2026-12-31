# Nia 弹窗设计规范（Dialog & Sheet）

NIA-120。适用于 `apps/zgx/ui` 里所有模态弹窗：桌面端对话框、侧滑/底部 Sheet，以及表单类弹窗里的字段排布与校验。实现以设计系统为准——`apps/zgx/ui/ds/dialog.luau`（容器）与 `apps/zgx/ui/ds/form.luau`（表单布局）；应用层只组合，不自己画容器、遮罩、footer 或错误条。各弹窗的盘点与迁移状态见 [`dialog-inventory.md`](dialog-inventory.md)。

## 1. 组件族

| 组件 | 文件 | 用途 |
| --- | --- | --- |
| `Dialog { … }` | `ds/dialog.luau` | 窗口中央的模态：问一句话，等一个回答。标题、说明、内容（过长时内部滚动）、foot 按钮。表单弹窗也用它。 |
| `Sheet { … }` | `ds/dialog.luau` | 从窗口右侧或底部滑出的较长工作面：标题、说明、可滚动正文、带发丝线的 foot（右侧 `end` 或底部 `bottom`）。 |
| `Form { … }` | `ds/form.luau` | 表单内容列：16pt 节奏。放在 `Dialog`/`Sheet` 的子节点位置。 |
| `FormSection { title?, description?, … }` | `ds/form.luau` | 有标题的一组相关字段：第三级标题（比字段标签重、比弹窗标题轻）、说明、内部 12pt 节奏。 |
| `FormRow { … }` | `ds/form.luau` | 两（或三）列等宽栅格，12pt 栏距；只放短而相关的字段。 |
| `FormError { title?, message, id? }` | `ds/form.luau` | 整张表单被拒绝时的错误摘要，放在内容末尾、按钮之前；`role="alert"`、`live="assertive"`。 |
| `TextField` / `TextArea` / `Select` / `Checkbox` / `Switch` / `RadioGroup` / `Segmented` / `Slider` / `DatePicker` 等 | `ds/*.luau` | 字段本体。统一走 `ds/field.luau` 的框：标签在上，提示或错误在下（错误自带图标并占位）。 |

`ds/init.luau` 导出 `Dialog`、`Sheet`、`Form`、`FormSection`、`FormRow`、`FormError`；也可以 `require("@ds/form")` 取 `Form` / `FormSection` / `FormRow` / `FormError`。

## 2. 结构（Anatomy）

```
┌──────────────────────────────────────────────────────┐  ← 圆角 16 · 玻璃面板 · shadow.lg
│  24                                                   │
│  标题（lg 16 semibold, text.primary）                 │  header：可带 20pt 图标
│  ─ 6pt ─                                             │
│  说明（md 14 / 20, text.secondary，可换行）            │
│  ─ 16pt ─                                            │
│  ┌ 内容区（可滚动，焦点环留 3pt 余量，上下 12pt 渐隐） ┐ │
│  │ Form：16pt 节奏                                   │ │
│  │   FormSection：标题 / 说明 / 字段（12pt）          │ │
│  │   FormRow：两列等宽（栏距 12pt）                   │ │
│  │   FormError：拒绝原因（danger wash + edge）        │ │
│  └──────────────────────────────────────────────────┘ │
│  ─ 16pt ─                                            │
│ ────────────────────────────────────────────────────── │  ← 发丝线 $border.subtle，通栏到面板边缘
│  16pt                                  [次要] [主要]   │  foot：24 左右内边距，16 上下，按钮间距 8
│  16pt                                                 │
└──────────────────────────────────────────────────────┘
```

- **Dialog 没有右上角 ×**：它的出口是文字按钮与 Esc / 点遮罩（`dismissable = false` 时只有按钮）。
- **Sheet** 有通栏 footer 时 × 让位给 footer；没有 footer 时标题行右侧自带 ×。Sheet 的正文区自己滚动，foot 固定在发丝线下方。
- **头部只说这是什么**：一句话说清做什么；解释放在 `body` / `description`。不要在内容区再放一条 caption 充当说明（本次迁移把 channel / frontdesk / report / memory / runtime 弹窗里的首行提示都移回了 `body`）。
- **内容区只放字段与表单级信息**：不把删除类操作混进字段流中间当普通字段（历史遗留见清单）；确认按钮只放 foot（确认输入的 `confirm_text` 字段例外，它是 guarded confirm 的一部分）。

## 3. 尺寸分级与 token

| Token | 值 | 用途 |
| --- | --- | --- |
| `$nia.dialog.sm` | 380pt | 一句话确认、单字段命名/重命名、危险确认。表单默认单列。 |
| `$nia.dialog.md` | 460pt | 常规表单（2–6 个字段）、带 `FormRow` 两列的短表单、provider key / MCP / 运行时设置。 |
| `$nia.dialog.lg` | 560pt | 长表单、多分组（定时任务、渠道配置、frontdesk、memory）；配合 `max_h` 内部滚动。 |
| `$nia.dialog.sheet` | 400pt | 侧滑 Sheet 默认宽；底部 Sheet 用 `size` 给高度（默认 360）。 |
| `w` | 数字 | 仅当列表/预览需要比三档更宽时显式覆盖（如 memory、updates）。 |
| `$nia.dialog.radius` | 16pt | 面板圆角（Sheet 同）。 |
| `$nia.dialog.shadow` | `$shadow.lg` | 面板投影；外层 stage 不投影（`$nia.dialog.stage` 为透明）。 |
| `$nia.dialog.tint` / `.solid` | `$surface.overlay` / `$nia.menu.solid` | 可模糊时用 tint（比菜单更密的玻璃，因为站在遮罩上），否则 solid。 |
| `$nia.dialog.scrim` | `{backdrop}` | zgx 模态自带遮罩，由主题给。 |

**选档规则**：能从 sm 说清就不用 md；出现 `FormRow`、多分组或 `TextArea` 至少 md；lg 只给真正长的表单，并且一定配 `max_h`（如定时任务 `max_h = 600`）让标题和按钮始终可见。

## 4. 间距节奏

| 位置 | 值 | 说明 |
| --- | --- | --- |
| 面板内边距 | `$space.5` = 24 | 头部、内容左右、底部都由它对齐；footer 的发丝线用负边距通栏到面板边缘。 |
| 头部 → 内容 | `$space.4` = 16 | 标题+说明成一个块，和内容之间留一步。 |
| 内容 → foot | `$space.4` = 16 | 内容底到发丝线。 |
| foot 内边距 | 上 16 / 下 16 / 左右 24 | 按钮高 32（md）。 |
| foot 按钮间距 | `$space.2` = 8 | `aside` 在起点，`Cancel` 与确认靠右成组。 |
| Form 顶层节奏 | `$space.4` = 16 | 块与块之间（section、单独字段、错误条）。 |
| FormSection 内节奏 | `$space.3` = 12 | 字段之间；标题块（标题+说明）与第一个字段也 12。 |
| 标题 / 说明之间 | `$space.1` = 4 | FormSection 的 title 与 description。 |
| FormRow 栏距 | `$space.3` = 12 | 两列等宽（`grow=1, basis=0, min_w=0`）。 |
| 字段标签 → 控件 | `$nia.space.tight` = 6 | 由 `ds/field.wrap` 负责。 |
| 字段控件 → 提示/错误 | 6 | 同上；错误与提示共用同一行位置，有错误时错误替换提示并带 12pt 图标。 |
| 滚动条渐隐 | 上下各 12 | `fade = { 12, 12 }`；焦点环外留 3pt（`RING`），字段视觉位置不变。 |

**不要**在调用方再套自己的 `gap` 去挤压字段：字段交给 `Form` / `FormSection` / `FormRow`。确实需要更紧的内部节奏（如报告策略的多行开关、安装弹窗的“选择文件”按钮跟在链接字段下）用 `gap` 参数显式收紧到 `$space.3` / `$space.2`，并写清原因。

## 5. 文字层级

| 角色 | 样式 | 色 |
| --- | --- | --- |
| 弹窗标题 | `lg` 16 / semibold，`heading = 2`（无障碍标题级） | `$text.primary` |
| 弹窗说明（`body` / `description`） | `md` 14 / 20，可换行 | `$text.secondary` |
| 分组标题（FormSection.title） | `sm` 13 / semibold | `$text.primary` |
| 分组说明（FormSection.description） | `sm` 13 / `line.sm`，可换行 | `$text.tertiary` |
| 字段标签 | `sm` 13 / medium | `$text.secondary` |
| 字段取值 / 输入 | `md` 14（大号字段 `lg`） | `$text.primary` |
| 字段提示 / 计数 | `sm` 13 / `line.sm`（计数 `xs` 等宽数字） | `$text.tertiary`；超限 warning/danger |
| 字段错误 | `sm` 13 / `line.sm` + `danger-triangle` 12 | `$nia.tone.danger.ink` |
| 表单错误摘要标题 | `sm` 13 / medium | `$text.primary` |
| 表单错误摘要正文 | `sm` 13 / `line.sm`（无标题时用 primary，有标题时 secondary） | `$text.secondary` / `$text.primary` |
| 按钮 | 由 `ds/button`：md 高 32，主按钮 accent / danger | — |

三级标题的关系：**弹窗标题（最大最重） > 分组标题（同字号但更重、主色） > 字段标签（更轻、次色）**。三者不要用同一视觉重量，否则长表单读成一片。

## 6. 表单栅格与字段排列

1. **默认单列满宽**（`w_full = true`）：每个字段独占一行。标签永远在控件上方（`ds/field` 的 label），不用 placeholder 代替标签。
2. **`FormRow` 放两列**：只用于两个都短、且彼此相关的字段（如 `Region` + `Host`、`Project` + `Workspace`、`ID` + `Secret`）。两列等宽、12pt 栏距，同一基线顶部对齐。超过两列或某一列需要长文本（URL、命令、路径、Prompt）时不要用 Row。
3. **分组用 `FormSection`**：3 个字段以上或语义分两类（如 “Target / Access”）时加标题与一句说明；不超过 1–2 个字段的短表单不必强行分组。
4. **条件字段用 `ds.Reveal`**：随选项出现/收起（MCP 的 remote/local、bearer/headers/oauth），展开的字段组内部也用 `FormSection`（不要求带标题）保持 12pt 节奏；`Reveal` 本身是 `Form` 的一个普通子项。
5. **开关/复选**：`Checkbox` 带 `description` 时一整行占满（label + 说明）；`Switch` 只用于设置行（`Settings.Row`）或与一段文字左右对齐的行，需给 `label` 作无障碍名。
6. **控件尺寸**：弹窗内字段一律默认 `md`（32pt 高）；不要在同一张表单里混用 `sm` / `md` / `lg` 字段。provider key 等历史写法里的显式 `size = "md"` 与默认等价，可去掉。
7. **必填**：当前不做星号标记；用禁用主按钮 + 可理解的条件/错误说明（或提交后 `FormError` 说缺什么）表达。`disabled = true` 必须有可见理由，否则优先允许点击并给出错误。
8. **长内容**：内容区超出可用高度（窗口高 − 2×24 边距 − 头部 − foot − 4×24 pad，至少 96pt）时自动滚动；需要更矮上限时给 `max_h`。滚动时标题和 foot 不动，内容上下 12pt 渐隐提示还有更多。

## 7. 表单控件观感

所有输入控件共享 `ds/field.luau`：

- 标签在上（`sm` medium 次色），控件是安静的内凹框（`$nia.field.bg` 等主题 token，玻璃模式用 `glass` 变体），悬停边缘变实，聚焦时取 accent 焦点环，错误时边缘与环转 danger。
- 多行 `TextArea`、`Select` 触发器、`SearchField` 等同一套框和状态优先级（invalid > focused > hovered > rest）。
- 前置/后置图标、密码显示切换、字数计数都画在框内或计数在右下，不用调用方手拼。
- 禁用态统一 `$nia.disabled` 透明度并阻止输入，不用另调颜色。
- 调用方不得在弹窗里用裸 `ui.text` 自造字段标签（迁移时发现的历史写法：`panel/home` 的图标分组标题已改为 FormSection；`devices` relay 弹窗手写保留行的错误改为 `FormError`）。

## 8. 校验与错误

两层，各司其职，可同时出现：

| 层 | 组件 | 位置 | 何时用 | 无障碍 |
| --- | --- | --- | --- | --- |
| 字段级 | 字段的 `error` 属性（`ds/field` 绘制） | 紧贴出错字段下方；**该行高度预留**（`$font.line.sm`），错误出现/消失不推开下方字段；有错误时替换 hint | 某一个字段的值不对（格式、重名、被宿主拒绝的那个字段） | `live="polite"`，小图标 + 文案 |
| 表单级 | `FormError { title?, message }` | 内容列的最后一个子项、foot 发丝线之上；随内容一起滚动 | 整次提交失败、跨字段规则、或需要人读的宿主拒绝原因（网络/离线/服务端） | `role="alert"` + `live="assertive"` |

规则：

- **表单内校验不弹 toast、不关闭弹窗**：`confirm.keep_open = true`，失败时把原因写进 `FormError`（或字段 `error`），已输入内容保留（`build` 的输入状态由调用方持有；`Dialog` 不会在失败时重置）。
- **提交中**：`confirm.busy` 显示转圈并吞掉点击；`hold = true` 时 Cancel、Esc、点遮罩都暂不生效，但不能丢掉焦点里输入框的选区。
- **错误摘要更新**：每次提交失败重写 message（同一 `FormError` 实例，不叠加多个）。
- **`confirm_text`**（危险操作要求输入名字）由 `Dialog` 内置：说明文字 + 等宽词 + `TextField`，Enter 确认，离开输入框不提交。
- 宿主给的原因如果有标题与细节，用 `title` + `message`；只有一句话时只用 `message`（单行落在图标旁）。例：定时任务弹窗 `title = failed_title` + `message = form_error`；MCP 自定义服务器弹窗只有 `message`；relay 弹窗字段错误给页面自己的话（“That address isn't a Nia relay — not saved.”），更详细的宿主原文进 `FormError`。

## 9. 按钮位次与 tone

自左至右（`justify = end`）：

1. `aside`（可选）：幽灵按钮，放在 foot 最左端，与右侧一组拉开。用于“跳过这些更新”这类第三条路。
2. `Cancel`（次要）：`tone = "secondary"`。默认文案 `common.cancel`；`cancel = false` 隐藏（如只读设置面板的 Done）；`cancel = "文字"` 可改文案。
3. 确认（主要）：`tone = "primary"`；危险操作用 `tone = "danger"`（`Dialog` 的 `tone = "danger"`）。

- 位置固定：**取消在左、确认在右**；主按钮永远在最右。不要调换，不要把确认放左边。
- 危险确认：红色实心按钮 + 焦点初始落在 Cancel（或第一个控件），Enter 不会误触删除；非危险且没有字段的确认弹窗焦点直接落在确认按钮上。
- `busy` 内联在标签位置转圈，不换文案宽度跳变；`disabled` 时不响应点击与 Enter。
- 不嵌套按钮组：弹窗内不要再手画一排 `justify = "end"` 的保存/取消按钮当 footer（历史遗留的嵌套 mini-form 见清单）。字段内联动作（如“选择文件…”“测试连接”）用 `tone = "ghost"` / `"secondary"` 的 `sm` 按钮，放在字段之后。

## 10. 滚动

- `Dialog`：只有中间内容区滚动；头部（标题/说明）、`confirm_text` 区块和 foot 固定。`max_h` 控制内容区最大高度（默认由窗口高度推出来）。滚动位置可经 `scroll_offset` 读写（如校验失败滚回顶部）。
- 内容滚动的渐隐只作用在滚动区上下 12pt；焦点环在滚动容器内预留 3pt（`RING`），字段不会因焦点环被裁而左右跳。
- `Sheet`：正文 `grow=1, min_h=0` 自己滚动；footer 固定且顶部有发丝线。`size` 是内容区之外的面板宽度（end）或高度（bottom）。
- 超长且高度有限的表单（如 Bot 的 Memory 列表）内容内部另有 `ui.scroll` 时，外层的 `Form`/Dialog 仍保持统一边距，内层滚动给定高度并放在 Form 子项中。

## 11. 多步骤

- 目前没有单独的 Stepper 弹窗外壳：新建 Bot 向导（`screens/bots/wizard.luau`）仍用 `Dialog`（md）承载，正文由向导自己的 `body()` 绘制，标题、busy/hold 与底部按钮沿用 Dialog 规则。
- 规范：多步弹窗保持同一尺寸档不跳动；每一步只有一个主按钮（下一步/完成），返回用 `Cancel` 语义或次要按钮，不新增第三个底部按钮；步骤间的错误用 `FormError`，不要用 alert/toast。若后续需要通用多步容器，应在 `Dialog` 之上扩展而不是复制 footer。

## 12. 关闭、焦点与键盘

| 行为 | 约定 | 实现 |
| --- | --- | --- |
| Esc | 关闭（除非 `hold()` 为真）；不触发 `confirm.on_click` | zgx 模态 `on_close` → `on_dismiss` → 关闭 |
| 点击遮罩 | 默认关闭；`dismissable = false` 关闭；`hold()` 时暂不关闭 | `dismiss_on_backdrop = dismissable` |
| 关闭动画中 | 面板继续淡出/缩小，但不再接收点击、键盘（`pointer_events = false`, `on_key` 拦截） | `blocked()` |
| 草稿保留 | 表单弹窗若要保留草稿，用 `on_dismiss` 保存状态（参考定时任务 `close_form`、panel home 的 `resume_slot`） | — |
| `hold` | key 校验中、保存/安装中：Cancel、Esc、点遮罩、aside 都不生效 | `hold = () => busy` |
| 初始焦点 | 非危险、无字段 → 确认按钮；危险 → Cancel（第一个控件）；有字段 → 第一个控件（`autofocus` 或第一个可聚焦控件） | Dialog `on_mount` / zgx 模态 |
| Enter | 普通单行 `TextField`（无自定 `on_key`、非 search/role、无 `on_commit`）在非危险弹窗里提交；多行 TextArea 不提交；`confirm_text` 的 Enter 确认 | `provide = { dialog_submit = go }`，`text_field` 读取 |
| 焦点回归 | 关闭后回到打开它的控件 | zgx 模态 |
| 危险确认 | 焦点默认在 Cancel；红色确认需要显式指向或 Tab 过去 | `Dialog` `tone = "danger"` |

`autofocus` 仍应写在首个字段上（即使 zgx 会聚焦第一个控件），这样重建/条件显示时意图明确；选择类重命名加 `select_on_focus`。

## 13. 动效

- Dialog 入场 200ms `motion.ENTER_FIRM`：从 0.94 倍、下方 8pt、透明 → 原位（带一点回弹）；透明度在前半程到 1。出场 `motion.EXIT_MS`，`in(2)` 更快离开。面板与内容一起移动，模态等面板退出后才隐藏。
- Sheet 入场 240ms `motion.ENTER_EASE`，只沿滑入方向平移（end 从右、bottom 从下），无回弹；出场同 `EXIT_MS`。
- `motion.reduced()` 时全部瞬时到位；减少动效不改变布局与焦点。
- 不要在弹窗里再加自定义缩放/位移动画；字段出现/收起用 `ds.Reveal`（240ms 高度缓动 + 40ms 后文案淡入）。

## 14. 无障碍

- 模态 `label` 为标题文本；标题 `heading = 2`。Sheet 用 `label = title`。
- 所有字段都有可访问名：`TextField` / `TextArea` / `Select` 用 `label` 或 `name`；`Switch` 给 `label`；图标按钮给 `label` 与 tooltip。
- 错误：字段错误 `live="polite"`；`FormError` `role="alert"` + `live="assertive"`。错误不只靠颜色——带图标与文字。
- 焦点环使用统一 `$focus.ring`，不被滚动容器裁切；可点击目标：按钮 md 32 高、图标按钮至少 24，表单控件 md 32。
- 文本对比走语义 token（`$text.primary/secondary/tertiary`、`$nia.tone.*.ink`），不写裸色值；亮/暗、磨砂/不透明两套都要检查。
- 键盘可达：Tab 顺序 = 视觉顺序（头 → 字段 → 错误（不聚焦）→ foot aside → Cancel → Confirm）；Esc 关闭；Enter 提交仅限普通单行输入。
- 动效遵循系统“减少动态效果”。

## 15. 代码写法

```lua
local ds = require("@ds")

ds.Dialog {
	open = open,
	title = ui.t("example.title"),
	body = ui.t("example.body"),           -- 一句话说明放这里，不在内容区塞 caption
	size = "md",
	confirm = { label = ui.t("common.save"), keep_open = true, busy = saving, on_click = save },
	cancel = ui.t("common.cancel"),
	ds.Form {
		ds.FormSection {
			title = ui.t("example.group_target"),
			description = ui.t("example.group_target_hint"),
			ds.TextField { value = name, label = ui.t("example.name"), autofocus = true, w_full = true },
			ds.FormRow {
				ds.Select { value = region, label = ui.t("example.region"), options = regions, w_full = true },
				ds.TextField {
					value = host, label = ui.t("example.host"), w_full = true,
					error = function() return field_error() end,   -- 字段自己的错，留在字段下
				},
			},
		},
		ds.FormSection {
			title = ui.t("example.group_access"),
			ds.TextField { value = token, label = ui.t("example.token"), password = true, hint = ui.t("example.token_hint"), w_full = true },
			ds.Checkbox { value = signed, label = ui.t("example.signed"), description = ui.t("example.signed_hint") },
		},
		ds.FormError {                                   -- 整次保存被拒绝的原因，在按钮上方
			id = "example-form-error",
			title = ui.t("example.failed_title"),
			message = function() return refused:get() end,
		},
	},
}
```

危险确认（无字段）：

```lua
ds.Dialog {
	open = removing, title = ui.t("example.remove_title"), body = ui.t("example.remove_body"),
	tone = "danger", confirm = { label = ui.t("common.remove"), keep_open = true, busy = busy, on_click = remove },
}
```

## 16. 该做 / 不该做

- 该：用 `Dialog` 的 `title` / `body` 表达层级；长表单分 `FormSection`；两列短字段用 `FormRow`；表单错误用 `FormError`；字段错误用字段的 `error`；危险操作 `tone = "danger"`；总是 `keep_open = true` 做异步保存以便失败时保留表单。
- 不该：自绘遮罩/面板/footer；在弹窗内再写一套保存/取消按钮组替代 footer；用 toast 报表单校验错误；关掉弹窗再弹 toast 说失败；错误只改边框颜色不加文字/图标；在同一表单里混用字段尺寸；把长文本字段塞进 `FormRow`；用 `ui.text` 手写字段标签或错误行（统一走 `ds/field` 与 `FormError`）。
