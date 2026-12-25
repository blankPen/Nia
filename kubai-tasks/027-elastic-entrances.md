# 让浮层、弹窗和展开区从触发处弹性入场

菜单、选择器、右键菜单、弹窗、配对码面板、Toast、面板里的工具条和页面切换都能入场，而且从各自触发的那一侧来。

## 设计依据

[kubai-elastic-entrances](https://vibedesign.tips/027-elastic-entrances/)（第 027 期）：回弹按尺寸递减；从触发器方向展开，沿展开轴先压扁再恢复；先快后慢，透明度早于形变完成；容器先到、内容稍后；列表项错开。

## Nia 的处理方式

- 动效模块 `ds/motion.luau` 增加统一的入场 API：`entrance(placement)` 按方位给出原点、位移与起始缩放（下方/上方 `±6px, scale(0.96, 0.86)`，左右 `±8px, scale(0.88, 0.98)`），`enter(el, e, opts)` 用 `cubicBezier(.22,1,.36,1)` 走形变、`out(3)` 先完成透明度，`pop_in(props, opts)` 给原生 popup 挂静态 `origin` 与 `on_mount`。`ENTER_FIRM = cubicBezier(.18,1.32,.32,1)` 用于居中面板的轻微过冲。低动效模式下只保留短淡化，不做位移与缩放。
- 原生 `ui.popover` / `ui.menu` 每次打开都会重建内容，所以 `Menu.panel` 一处接入 `pop_in` 就覆盖了下拉菜单、Select、上下文菜单、命令面板里的菜单、设置页的浮层菜单；`context_menu`、`sidebar` 的三处 flyout、`session_overview` 的浮层单独包了 `pop_in`。
- `ds/dropdown` 的模型选择器面板要求不透明（测试逐帧检查 `opacity == 1`），所以 `pop_in` 支持 `fade = false`：只做形变归位，不淡入。
- `ds/dialog` 与 `ds/Sheet` 使用 `ENTER_FIRM`（200ms）与较平缓的 `SHEET_IN`（240ms），居中面板从 `translateY(8px) scale(0.94)` 入场；退出保持 150ms ease-in。`ds/command_palette` 同样改为 200ms 轻微过冲、`y` 从 8 归零；`ds/toast` 从底边外 12px、`scale(0.96)` 弹入并用弹簧重排。
- 面板内的出现：`ds/composer_dock`（药丸、行、队列）、`ds/composer_cargo`（附件芯片）、`ds/transcript`（动作条、跳到最新）、`ds/delegation`（状态图标）、`screens/onboarding` 步骤切换统一换成 `ENTER_EASE` / `ENTER_FIRM`，去掉夸张的模糊与 outExpo。
- 未改动：`ds/lightbox` 已有自己的快节奏过场；zgx 原生 tooltip 没有动画接口且方位未知，保留其自身淡入。

## 验收

- `scripts/dev.sh ui 'with motion reduced'`：7 通过（含弹窗低动效淡化）。
- `scripts/dev.sh ui 'dropdown'`、`'select'`、`'toast'`、`'palette'`、`'dialog'`、`'picker'`、`'composer'`、`'menu'`、`'sidebar'` 定向通过（除已知的本地环境基线失败）。
- 模型选择器两项动效测试通过：面板打开、展开、收拢及跟随触发器移动时保持实心。

[公共动效入口](../apps/zgx/ui/ds/motion.luau) · [菜单面板](../apps/zgx/ui/ds/menu.luau) · [弹窗](../apps/zgx/ui/ds/dialog.luau)

[回到实施与验证记录](README.md)
