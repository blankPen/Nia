# 7　让按下状态可辨且不移动布局

让人能区分选中、悬停和按住，保留原有焦点环与控件边界。

## 设计依据

[001 按钮按压反馈](https://vibedesign.tips/001-skeuomorphic-buttons/)、[011 缓动曲线](https://vibedesign.tips/011-easing-curves/)、[028 布局偏移](https://vibedesign.tips/028-layout-shift/)

## Nia 的处理方式

只用颜色反馈。按下时立即加深，松开后用 110 ms 缓出。选中底色保留。危险操作使用主题危险色。拖出取消时移除按压反馈。

用独立于布局和指针命中的色层处理切换按钮、危险图标和选择器。危险菜单行使用独立按下色。底色从主题正文色或危险色推导。

[ds/control](../apps/zgx/ui/ds/control.luau)、[ds/toggle_button](../apps/zgx/ui/ds/toggle_button.luau)、[ds/icon_button](../apps/zgx/ui/ds/icon_button.luau)、[ds/select](../apps/zgx/ui/ds/select.luau)、[ds/menu](../apps/zgx/ui/ds/menu.luau)、[ds/tokens](../apps/zgx/ui/ds/tokens.luau)

## 验收

在浅色和深色主题中分别悬停、拖出、松开和点击。拖出时状态不变，明确点击只切换一次，前后边界一致。自定义主题下的主观明暗强度仍需肉眼复核。

[回到实施与验证记录](README.md)
