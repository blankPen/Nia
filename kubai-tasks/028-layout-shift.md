# 页面布局位移排查

按 [kubai-layout-shift](https://vibedesign.tips/028-layout-shift/)（第 028 期）的清单扫了一遍 `apps/zgx/ui`：提示消息与数字有没有预留位置、高度变化有没有过渡、加粗有没有改变字宽、条件出现的内容会不会把周围顶走、悬停/按下/聚焦会不会改尺寸。能就地修的在共享组件里修了，剩下按影响记下来。

## 已修

| 位置 | 问题 | 处理 |
| --- | --- | --- |
| `ds/field.luau` `notes()` | 字段声明了 `error` 却没给 `hint` 时，错误行是 `ui.show`，出现/消失时字段下方整体跳动 | 没有 `hint` 时也渲染一行 `$font.line.sm` 的隐藏占位，错误行高度恒定 |
| `screens/chat/session.luau` 旧工作目录提示、轮换提示 | `ds.Banner` 由 `ui.show` 直接挂入/移出，消息条出现时把对话区顶下去一截 | 换 `ds.Reveal`，高度 240ms 展开/150ms 收起 |
| `screens/files/init.luau` 两处 `files.notice` 提示条 | 同上 | 同上 |
| `screens/settings/pairing_code.luau` 加入配对码错误行 | 错误出现时把居中按钮挤下去 | 常驻一行 `min_h`，文字函数切换，位置不动 |
| `screens/settings/devices.luau` 中继地址对话框 | 失败时在字段下新增「标题 + 宿主原因」两行，对话框变高、按钮下移 | 标题走字段 `error`（位置固定）；宿主原因占一行常驻的 `min_h`，用透明度切换 |
| `ds/composer_dock.luau` 待办步骤行 | 进行中/已完成与待办之间切 `font.weight`，折行文字重排、行高变化 | 固定 `$font.weight.regular`，只靠颜色区分状态 |
| `screens/bots/wizard.luau`、`screens/bots/settings_tab.luau`、`screens/settings/mcp.luau`、`screens/settings/workspaces.luau`、`screens/settings/add_agent.luau` 的条件字段/区块 | 展开时下方内容瞬移 | 统一换 `ds.Reveal` |

## 排查后未改（按影响排序）

| 位置 | 现象 | 影响 | 建议 |
| --- | --- | --- | --- |
| `ds/session_row.luau:119-123` | `M.label` 的 `strong`（当前会话、选中、被挑中）把字重从 regular 切到 medium，紧凑行里标题宽度变化、被截断的字数可能变 | 每次选会话侧栏多行文字横向微抖 | 字重固定，用背景/左侧强调条或颜色表达选中（028「keep bold width」）；改动面在侧栏和会话列表，需另行验收 |
| `screens/settings/workspaces.luau:902-925` `line()` | 详情里的大小、会话数等数值文本没开 `tabular = true` | 数据刷新时数字宽度不等，右侧截断位置轻跳 | 给 `ui.text` 加 `tabular = true`（对 mono 路径无影响） |
| `ds/date_picker.luau:320-322` | 选中日从 regular 切到 semibold | 格子固定宽高，只在格内轻微居中偏移，不推挤其它格 | 可改为固定 semibold 或仅换底色，优先级低 |
| `screens/settings/mcp.luau` 连接对话框 `connect_body`（约 685 行起） | `waiting / client / key / account / error` 五步整块内容直接替换，高度各不相同 | 对话框高在步骤之间跳变；步骤是用户操作触发的，且 `sm` 宽度下表单一屏可读，可接受 | 若要做，用 `ds.Reveal` 包住逐字段，但状态机跨步同屏切换，改动大 |
| `screens/settings/providers.luau:977`、`screens/settings/projects.luau:610` | `ui.presence` 只做 120ms 淡入淡出，切换的两种视图高度不同 | 淡出后会直接跳到新高度，页面主体不在操作焦点附近 | 已有淡入过渡，可接受；若要更平滑按 `Reveal` 方式量高 |
| `screens/project_scan.luau`、`screens/settings/projects.luau` 扫描对话框 | 固定 `h = 360` 的滚动区，加载时 3 行骨架换成真实列表 | 对话框本身不动，只有内部列表替换；骨架行数固定，换入的列表行数随项目数变化 | 可把骨架做成与预期行数相同的占位，收益有限 |
| `ds/command_palette.luau` 头部 | 搜索图标与等待 spinner 互换、面包屑出现 | 在同一行 flex 内，输入框 `grow` 吸收宽度变化，行高不变 | 无需处理 |

## 确认无位移的部分

- 按钮（`ds/button.luau`）：悬停/按下只改背景与颜色；`WorkingButton` 忙碌时保留标签占位、300ms 后把 spinner 绝对定位叠上去，宽度不缩；禁用只在真禁用而非忙碌时降透明度。
- `ds/settings.luau` 的 `Row`、`ds/switch.luau`、`ds/checkbox.luau`、`ds/select.luau`：状态变化只换底色、描边或勾选，尺寸不变；聚焦用 outline 不用 border。
- 滚动条是覆盖式（`ds/rail`）；数字徽标、字段计数、会话行 PR 号、工具详情、git 变更统计都已带 `tabular = true`。
- 重命名行（`rename_row`）在不变的显示行上叠绝对定位输入框；`ds/dialog` 宽度按尺寸档固定，内容滚动不撑高；`ds/lightbox` 全屏层不参与布局。

[字段](../apps/zgx/ui/ds/field.luau) · [会话行](../apps/zgx/ui/ds/session_row.luau) · [工作区设置](../apps/zgx/ui/screens/settings/workspaces.luau)

[回到实施与验证记录](README.md)
