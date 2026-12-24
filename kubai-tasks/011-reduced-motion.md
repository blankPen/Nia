# 6　让已打开的控件响应低动效设置

切换系统或应用动效偏好时，正在移动的控件也能到达目标位置。

## 设计依据

[011 缓动曲线](https://vibedesign.tips/011-easing-curves/)、[015 界面连续性](https://vibedesign.tips/015-ui-continuity/)、[027 入场与中断](https://vibedesign.tips/027-elastic-entrances/)

## Nia 的处理方式

普通模式保留原弹簧参数。低动效时尺寸、旋转和命中位置直接到位。命令面板主动取消时淡出 100 ms，执行命令时立即交接焦点。

为尺寸和弹簧绑定增加可中断的状态监听。目标变化时从当前位置接续，减弱动效时取消运行中的动画。输入框宽度、开关、滑块、下拉箭头、子会话和命令面板使用共享动效逻辑。

[ds/motion](../apps/zgx/ui/ds/motion.luau)、[screens/chat/composer](../apps/zgx/ui/screens/chat/composer.luau)、[ds/slider](../apps/zgx/ui/ds/slider.luau)、[ds/session_lanes](../apps/zgx/ui/ds/session_lanes.luau)、[ds/command_palette](../apps/zgx/ui/ds/command_palette.luau)、[ds/composer_dock](../apps/zgx/ui/ds/composer_dock.luau)

## 验收

在 1600 × 900 pt 窗口打开会话，再打开减少动态效果。将宽度从默认切到宽，第 2 和第 40 帧均为 940 pt。恢复普通模式，展开途中再次开启减少动态效果，确认宽度立即落定。

[回到实施与验证记录](README.md)
