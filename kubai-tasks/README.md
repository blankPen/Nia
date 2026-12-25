# Nia 桌面端交互改进

本次覆盖桌面端共享设计系统和常用操作。8 项均已实施。每项记录包括 Kubai 原文链接、产品取舍、代码入口和验收方法。

1. [把回车交给当前控件](009-dialog-keys.md)
2. [关闭弹窗时停止接收操作](027-dialog-exit.md)
3. [让失败的表单可以原地重试](017-async-forms.md)
4. [选中菜单项后立即执行](011-context-menu.md)
5. [把单次发送和默认偏好分开](020-send-once.md)
6. [让已打开的控件响应低动效设置](011-reduced-motion.md)
7. [让按下状态可辨且不移动布局](001-press-feedback.md)
8. [统一菜单内距、行距和嵌套圆角](004-menu-geometry.md)

## 验证记录

在当前工作树中用项目固定版本的 zgx 运行了 72 组定向筛选，共 148 个不同用例通过。测试使用模拟接口，未删除真实操作或创建真实 Bot。重点复查可运行以下命令。

```sh
scripts/dev.sh ui 'interaction:'
scripts/dev.sh ui 'with motion reduced'
scripts/dev.sh ui 'long dropdown:'
scripts/dev.sh ui 'edit project:'
```

[公共交互测试](../apps/zgx/ui/tests/interaction.test.luau)覆盖弹窗、键盘、重试和点击反馈。[发送测试](../apps/zgx/ui/tests/composer_busy_send.test.luau)覆盖单次操作、偏好、中英文和窄窗口。[宽度测试](../apps/zgx/ui/tests/chat_width.test.luau)覆盖运行中切换动效。

三项长下拉测试原本缺少选中项目，无法打开分支菜单。补齐模拟项目后，三项使用原断言通过，已从[已知失败清单](../scripts/ci/zgx-known-failures.txt)移除。

本地化检查为 0 个问题。设计 lint 为 0 个错误，179 条警告与原分支一致。使用框架 CI 同版本的 luau-lsp 1.70.1 对照提交 `53b7aec7`，类型检查仍有 1,422 个错误，原分支为 1,426 个。按文件和诊断内容排除路径及行号变化后没有新增诊断。

## 验证边界

本轮通过 zgx 测试宿主运行真实 Luau 组件，检查控件树、事件、焦点、位置和动画帧。原生中文输入法候选确认、系统级辅助功能朗读、自定义主题下的实际视觉强度未做真机验收。移动端未改动。

## 第二轮：入场动效、表单布局与布局位移

参考 Kubai 的入场（027）、选择控件（020）、拥挤布局（033）与布局位移（028）四期，对共享设计系统和设置/表单页面再做一轮。本轮改动尚未提交。

1. [让浮层、弹窗和展开区从触发处弹性入场](027-elastic-entrances.md)
2. [表单布局与选择控件：Bot 设置、设置对话框](033-forms-layout.md)
3. [页面布局位移排查](028-layout-shift.md)

### 验证记录

只跑了与改动相关的定向筛选，没有跑 Luau 全量（约 10 分钟）。本轮结果：

- `bots: ` 29 通过；`relay` 10 通过；`with motion reduced` 7 通过；`MCP` 2 通过；`files` 31 通过；`settings` 30 通过；`dialog` 22 通过；`dropdown` 3、`select` 6、`toast` 4、`palette` 20 通过；配对码、工作区规则、自有代理各筛选全过。
- 宽泛筛选（`own` 169/5、`sidebar` 52/3、`composer` 99/5、`menu` 42/1）的失败都是本机既有的基线失败，与改动前同一批用例（会话分支页脚、项目扫描/工作区位置、插件自有说明、侧栏空项目等），未逐一复查。
- `python3 tools/i18n.py check`：新增文案无缺失，仍报原有的 `missing in en: bots.settings.effort_`（`settings_tab.luau` 里动态拼接的键）。
- 没有运行 `zgx check`（本机未装 luau-lsp）。

### 验证边界

动效通过 zgx 测试宿主检查最终位置与透明度，回弹曲线的手感需要真机看一眼；表单截图只覆盖了 360px 窄面板的既有断言，其余靠控件树与高度断言。
