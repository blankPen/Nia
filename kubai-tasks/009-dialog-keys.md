# 1　把回车交给当前控件

取消和换行都要可靠。只有单行输入框和明确的确认按钮可以提交表单。

## 设计依据

[009 浮层选择](https://vibedesign.tips/009-overlays/)、[015 界面连续性](https://vibedesign.tips/015-ui-continuity/)

## Nia 的处理方式

单行输入框优先执行自己的按键和提交逻辑。普通输入框可以接收弹窗的默认提交动作。搜索框、组合框、多行编辑器和危险操作不继承这个动作。需要输入确认词时，只有内容匹配才能提交。

移除面板统一捕获 Enter 的逻辑。通过组件上下文把普通确认动作交给单行输入框。保留多行编辑器原有的组合键逻辑。

[ds/dialog](../apps/zgx/ui/ds/dialog.luau)、[ds/text_field](../apps/zgx/ui/ds/text_field.luau)、[ds/text_area](../apps/zgx/ui/ds/text_area.luau)

## 验收

新建 Bot 后按 Tab 到取消，再按 Enter，创建次数应为 0。说明框连按两次 Enter 保留两个换行。展开智能体菜单后连续按两次 Esc，依次关闭菜单和弹窗。

[回到实施与验证记录](README.md)
