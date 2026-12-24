# 3　让失败的表单可以原地重试

阻止重复写入，避免保存过程中按钮变宽，保留失败前的输入和焦点。

## 设计依据

[017 加载状态](https://vibedesign.tips/017-loading-states/)、[016 Toast 与通知](https://vibedesign.tips/016-toast-or-notification/)、[028 布局偏移](https://vibedesign.tips/028-layout-shift/)

## Nia 的处理方式

提交后立即阻止重复点击，300 ms 后仍在等待才显示进度。Bot 创建失败只在表单内说明原因。对本次调整的表单，Esc 和遮罩保留当前草稿，明确点取消则放弃。草稿仅在当前窗口内存中保留，切换编辑对象不会套用前一个草稿。

按钮保留原标签参与布局，进度环绝对定位。Bot 创建、项目编辑和面板操作保存等到成功再关闭。写入期间保留输入框的焦点，限制关闭。面板操作按工作区和来源区分草稿，项目图片在上传被拒后保留本地裁切信息。

[ds/button](../apps/zgx/ui/ds/button.luau)、[ds/dialog](../apps/zgx/ui/ds/dialog.luau)、[screens/bots/wizard](../apps/zgx/ui/screens/bots/wizard.luau)、[screens/shell/project_editor](../apps/zgx/ui/screens/shell/project_editor.luau)、[screens/panel/home](../apps/zgx/ui/screens/panel/home.luau)

## 验收

分别模拟立即成功、500 ms 后失败和慢速重试成功。检查等待前后按钮边界相同，失败后名字仍在、输入框仍有焦点。添加操作输入多行后按 Esc，重开仍在。改点导入时应显示导入的命令。

[回到实施与验证记录](README.md)
