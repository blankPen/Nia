# 2　关闭弹窗时停止接收操作

关闭请求一旦成立，正在退场的按钮就不能再次派发动作，后方页面也不能收到同一次点击。

## 设计依据

[009 浮层选择](https://vibedesign.tips/009-overlays/)、[027 入场与中断](https://vibedesign.tips/027-elastic-entrances/)、[011 缓动曲线](https://vibedesign.tips/011-easing-curves/)

## Nia 的处理方式

保留 200 ms 进入、130 ms 退出、0.98 至 1 的缩放和 4 pt 位移。低动效模式直接到位。弹窗可快速重开，危险确认词每次重置。

把视觉阶段和业务开关分开。关闭时让遮罩留在原位，停止面板输入。确认和第三按钮共用一次性派发检查。重新打开时取消上一次退场，结束回调复核开关。

[ds/dialog](../apps/zgx/ui/ds/dialog.luau)、[screens/panel/home](../apps/zgx/ui/screens/panel/home.luau)

## 验收

用模拟的 Dev server 操作测试双击删除和 Esc 后点击。删除回调分别为 1 次和 0 次。两种动效模式下再测 0、1、3、7、10 帧间隔的取消、重开与连按。危险弹窗取消后焦点回到编辑器的删除入口。

[回到实施与验证记录](README.md)
