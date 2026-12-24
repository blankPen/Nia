# 5　把单次发送和默认偏好分开

允许当前消息临时选择发送方式，同时保持下一条消息的默认行为。

## 设计依据

[020 选择控件](https://vibedesign.tips/020-choice-controls/)、[025 悬停时机](https://vibedesign.tips/025-hover-timing/)、[009 浮层选择](https://vibedesign.tips/009-overlays/)

## Nia 的处理方式

主按钮和快捷键沿用「设置 → 通用」。运行中有可发送内容且两种方式都可用时显示箭头。悬停仅解释，点击或键盘打开命令菜单。附件、更换模型配置、智能体无法接收中途消息时显示排队。语音输入和队列编辑期间不提供单次菜单。

移除菜单对持久偏好的写入，菜单项只发送当前草稿。在会话层判断发送能力，保留底层的最终校验。草稿清空或本轮结束时收起菜单。

[ds/composer](../apps/zgx/ui/ds/composer.luau)、[screens/chat/composer](../apps/zgx/ui/screens/chat/composer.luau)、[screens/chat/store](../apps/zgx/ui/screens/chat/store.luau)、[screens/settings/prefs](../apps/zgx/ui/screens/settings/prefs.luau)

## 验收

默认立即发送时仅排队一条，下一条仍立即发送。再用默认排队和键盘选择测试反向路径。按 Esc 保留原稿。换模型或加入图片后，只显示实际可用的排队操作。

[回到实施与验证记录](README.md)
