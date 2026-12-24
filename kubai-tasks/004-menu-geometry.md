# 8　统一菜单内距、行距和嵌套圆角

让侧栏飞出层、发送菜单、权限下拉和命令面板保持同一套几何规则。

## 设计依据

[004 递进式圆角](https://vibedesign.tips/004-continuous-corners/)、[033 布局分组](https://vibedesign.tips/033-crowded-layouts/)、[补充笔记 · 设计系统检查](https://x.com/Kubai087/status/2123266417671958600)

## Nia 的处理方式

默认菜单外圆角 8 pt，边框 1 pt，内距 4 pt，贴边行高亮圆角为 3 pt。命令面板外圆角 12 pt，对应高亮圆角 7 pt。普通连续行距 2 pt，图标与文字间距按用途使用 4、6 或 8 pt。

侧栏复用派生圆角。发送菜单使用公共分组和菜单行。下拉列表将文字样式与行距分开，列表高度、虚拟行步长和键盘定位共用行距。补齐长列表测试所需的选中项目。

[ds/menu](../apps/zgx/ui/ds/menu.luau)、[ds/sidebar](../apps/zgx/ui/ds/sidebar.luau)、[ds/dropdown](../apps/zgx/ui/ds/dropdown.luau)、[ds/command_palette](../apps/zgx/ui/ds/command_palette.luau)、[ds/composer](../apps/zgx/ui/ds/composer.luau)、[ds/tokens](../apps/zgx/ui/ds/tokens.luau)

## 验收

在 760 × 500 pt 的中英文界面检查发送菜单。行距 2 pt，行到外边缘共 5 pt，最后一行完整显示。分支列表用 2,000 个条目验证首尾跳转与选择，用 300 个条目验证逐行导航。

[回到实施与验证记录](README.md)
