# 4　选中菜单项后立即执行

去掉普通命令执行前的两段闪烁等待，保持二次确认清楚可读。

## 设计依据

[011 缓动曲线](https://vibedesign.tips/011-easing-curves/)、[002 级联菜单](https://vibedesign.tips/002-cascade-menu/)、[015 界面连续性](https://vibedesign.tips/015-ui-continuity/)

## Nia 的处理方式

普通命令当次执行。切换项沿用保持菜单打开的约定。危险项保留 300 ms 防双击保护。级联菜单的指针安全区保持原样。

菜单项先锁定本次选择并关闭菜单，再调用动作。确认文案和辅助功能名称一起更新。危险项失焦时解除确认并取消计时。

[ds/context_menu](../apps/zgx/ui/ds/context_menu.luau)、[ds/menu](../apps/zgx/ui/ds/menu.luau)

## 验收

选择编辑后，下一帧打开弹窗且只有一次选择回调。选择移除后，下一帧已能读到完整问题。立即双击不执行，保护间隔过后用键盘确认只执行一次。

[回到实施与验证记录](README.md)
