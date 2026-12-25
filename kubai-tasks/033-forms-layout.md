# 表单布局与选择控件：Bot 设置、设置对话框

表单里的开关、复选框、选择器、标签和对齐按「按提交生效用复选框、即时生效用开关」「必填项有标签、错误行留位」重排。

## 设计依据

[kubai-choice-controls](https://vibedesign.tips/020-choice-controls/)（第 020 期）、[kubai-crowded-layouts](https://vibedesign.tips/033-crowded-layouts/)（第 033 期）、[kubai-layout-shift](https://vibedesign.tips/028-layout-shift/)（第 028 期）。

## Nia 的处理方式

- 新增 `ds/reveal.luau`：条件出现的字段/编辑器用动画高度展开（240ms `cubicBezier(.22,1,.36,1)`，内容晚 40ms 淡入；收起 150ms ease-in，收完才移出树），内容按自然高度测量、随宽度重排不抖动，低动效直接到位。`ds.Reveal { open = …, … }` 已在 `ds/init.luau` 导出。
- **新建 Bot 向导**（`screens/bots/wizard.luau`）：Slim 从设置行开关改为带说明的复选框（表单提交时生效）；模板按钮移到展开区上方，点击后模板列表在下方展开，不再把按钮顶走；「Computer / Agent」两列统一成同高字段，只读值用字段标签与 32pt 行高和选择器基线对齐；失败提示也走 Reveal。
- **Bot 设置 Tab**（`screens/bots/settings_tab.luau`）：
  - 模型设置对话框分成「聊天模型 + Slim 复选框」与「Worker 代理 + 条件出现的 Worker 模型」两组，中间用一条细线分隔；Slim 与频道通知都从设置行开关改为带说明的复选框。
  - 频道对话框：去掉只有一个选项的「Channel」下拉；「接收范围」补上可见标签；项目和分支两个短字段并排一行；进度/交付通知用复选框；占位文案接入中英文 locale，不再在英文界面出现中文占位；凭据区与行为区用细线分组。
  - 灵魂编辑器、项目分支编辑器、Worker 模型字段条件出现时用 Reveal 展开；前缀字段补了可见标签。
- **设置页对话框**：
  - 中继地址对话框（`screens/settings/devices.luau`）补可见标签「Relay 地址」，标题走字段错误（红边 + 红色提示），宿主返回的具体原因占一行固定高度的位置，答案到达时对话框不再跳动。
  - 配对码加入对话框（`screens/settings/pairing_code.luau`）的错误行常驻占位，码错时不挤动按钮。
  - MCP 添加/编辑表单（`screens/settings/mcp.luau`）的「同步到其他设备」改为复选框，条件字段（远程/本地、Bearer、Headers、自己的 OAuth 应用、错误）全部用 Reveal 展开。
  - 工作区面板的命中列表、工作区详情、自有代理失败提示也改为 Reveal。
- **字段错误行**（`ds/field.luau`）：字段声明了 `error` 但没有 `hint` 时，空一行高度占位；错误出现或消失时字段及下方内容不再位移（MCP 已有的 hint+error 字段本来就在同一位置互换）。

## 验收

- `scripts/dev.sh ui 'bots: '`：29 通过；包含 360px 窄面板的行布局断言、向导模板/选择 Pi、频道保存。
- `scripts/dev.sh ui 'relay'`、`'rule'`、`'a workspace'`、`'workspaces'`、`'MCP'`、配对码三个流程测试通过。
- `scripts/dev.sh ui 'with motion reduced'` 7 通过；`apps/zgx` 下 `python3 tools/i18n.py check` 新增文案无缺失（仅剩原有的 `effort_` 动态键提示）。

[Reveal](../apps/zgx/ui/ds/reveal.luau) · [Bot 向导](../apps/zgx/ui/screens/bots/wizard.luau) · [Bot 设置](../apps/zgx/ui/screens/bots/settings_tab.luau) · [字段](../apps/zgx/ui/ds/field.luau)

[回到实施与验证记录](README.md)
