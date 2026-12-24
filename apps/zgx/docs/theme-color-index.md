# 主题配色静态检查索引

判定、例外原因和参数说明见[配色指南](theme-colors.zh-CN.md)。行号相对仓库根目录，每组按命中行去重。
在仓库根目录运行 `python3 apps/zgx/tools/theme_audit.py > apps/zgx/docs/theme-color-index.md` 可刷新。

范围包括桌面 UI、模板、插件、桌面 Rust、Android 主源码、iOS 与移动 Rust。匹配十六进制色值、基础色阶、部分数值构造和系统色。
跳过示例、测试目录、夹具、生成绑定、图标表和基础色阶表。未解析素材、平台资源、拼接表达式及运行时继承。命中可能是遮罩、数学常量或回退值。

## 对比度锚点、宿主保护层及图表渲染

3 个文件，31 行。

- [apps/zgx/ui/ds/palettes.luau](../../../apps/zgx/ui/ds/palettes.luau#L125)　125
- [apps/zgx/src/mermaid.rs](../../../apps/zgx/src/mermaid.rs#L108)　108, 109, 180, 460
- [apps/zgx/src/plugins/host_bar.rs](../../../apps/zgx/src/plugins/host_bar.rs#L259)　259, 260, 262, 263, 264, 265, 267, 268, 269, 270, 271, 272, 276, 277, 279, 280, 281, 282, 284, 285, 286, 287, 288, 289, 356, 526

## 桌面组件、插件、脚本与着色器（需逐项判断）

15 个文件，33 行。

- [apps/zgx/ui/ds/avatar.luau](../../../apps/zgx/ui/ds/avatar.luau#L18)　18
- [apps/zgx/ui/ds/badge.luau](../../../apps/zgx/ui/ds/badge.luau#L266)　266
- [apps/zgx/ui/ds/decode.luau](../../../apps/zgx/ui/ds/decode.luau#L53)　53, 62
- [apps/zgx/ui/ds/effects.luau](../../../apps/zgx/ui/ds/effects.luau#L64)　64, 164, 225
- [apps/zgx/ui/ds/mermaid.luau](../../../apps/zgx/ui/ds/mermaid.luau#L78)　78
- [apps/zgx/ui/ds/status.luau](../../../apps/zgx/ui/ds/status.luau#L186)　186
- [apps/zgx/ui/ds/tile.luau](../../../apps/zgx/ui/ds/tile.luau#L135)　135, 137, 178, 180, 185, 187
- [apps/zgx/ui/ds/title_bar.luau](../../../apps/zgx/ui/ds/title_bar.luau#L367)　367
- [apps/zgx/ui/ds/visual_ink.luau](../../../apps/zgx/ui/ds/visual_ink.luau#L128)　128
- [apps/zgx/ui/intro.luau](../../../apps/zgx/ui/intro.luau#L291)　291, 293, 294, 295, 619, 635, 809, 811, 812, 813
- [apps/zgx/ui/screens/panel/annotate_script.luau](../../../apps/zgx/ui/screens/panel/annotate_script.luau#L36)　36
- [apps/zgx/ui/screens/shell/project_editor.luau](../../../apps/zgx/ui/screens/shell/project_editor.luau#L375)　375
- [apps/zgx/ui/screens/shell/updates.luau](../../../apps/zgx/ui/screens/shell/updates.luau#L838)　838, 868
- [apps/zgx/ui/screens/themes/editor.luau](../../../apps/zgx/ui/screens/themes/editor.luau#L127)　127
- [apps/zgx/ui/screens/themes/smart.luau](../../../apps/zgx/ui/screens/themes/smart.luau#L4)　4

## 移动端基础色板及终端色表

5 个文件，189 行。

- [apps/android/app/src/main/java/sh/nia/android/design/Palette.kt](../../../apps/android/app/src/main/java/sh/nia/android/design/Palette.kt#L22)　22, 26, 31, 32, 34, 35, 36, 37, 38, 39, 40, 41, 43, 44, 45, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 66, 70, 71, 72, 73, 82, 83, 87
- [apps/android/app/src/main/java/sh/nia/android/design/Theme.kt](../../../apps/android/app/src/main/java/sh/nia/android/design/Theme.kt#L29)　29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103
- [apps/ios/Nia/Design/Palette.swift](../../../apps/ios/Nia/Design/Palette.swift#L13)　13, 15, 16, 17, 18, 19, 20, 21, 23, 24, 25, 26, 27, 28, 29, 30, 31, 37, 38, 39, 43, 58, 59, 60, 63, 65, 66, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 96, 97
- [crates/mobile/src/terminal/color.rs](../../../crates/mobile/src/terminal/color.rs#L17)　17, 18, 21, 22, 26, 27, 28, 29
- [crates/mobile/src/visual/palette.rs](../../../crates/mobile/src/visual/palette.rs#L53)　53, 54, 58, 59, 61, 62, 63, 64, 65, 111, 112, 113, 114, 115, 116

## 移动端组件、资源与渲染代码（需逐项判断）

31 个文件，76 行。

- [apps/android/app/src/main/java/sh/nia/android/core/Wallpaper.kt](../../../apps/android/app/src/main/java/sh/nia/android/core/Wallpaper.kt#L115)　115, 116, 117
- [apps/android/app/src/main/java/sh/nia/android/design/BrandMarks.kt](../../../apps/android/app/src/main/java/sh/nia/android/design/BrandMarks.kt#L39)　39
- [apps/android/app/src/main/java/sh/nia/android/design/WallpaperHero.kt](../../../apps/android/app/src/main/java/sh/nia/android/design/WallpaperHero.kt#L64)　64
- [apps/android/app/src/main/java/sh/nia/android/terminal/TerminalView.kt](../../../apps/android/app/src/main/java/sh/nia/android/terminal/TerminalView.kt#L658)　658
- [apps/android/app/src/main/java/sh/nia/android/transcript/RowModel.kt](../../../apps/android/app/src/main/java/sh/nia/android/transcript/RowModel.kt#L183)　183, 187
- [apps/android/app/src/main/java/sh/nia/android/transcript/Widgets.kt](../../../apps/android/app/src/main/java/sh/nia/android/transcript/Widgets.kt#L329)　329, 334, 335, 339, 394
- [apps/android/app/src/main/java/sh/nia/android/ui/AgentAccountsScreen.kt](../../../apps/android/app/src/main/java/sh/nia/android/ui/AgentAccountsScreen.kt#L374)　374
- [apps/android/app/src/main/java/sh/nia/android/ui/Components.kt](../../../apps/android/app/src/main/java/sh/nia/android/ui/Components.kt#L146)　146, 149, 380
- [apps/android/app/src/main/java/sh/nia/android/ui/ComposerParts.kt](../../../apps/android/app/src/main/java/sh/nia/android/ui/ComposerParts.kt#L159)　159
- [apps/android/app/src/main/java/sh/nia/android/ui/ComposerSurface.kt](../../../apps/android/app/src/main/java/sh/nia/android/ui/ComposerSurface.kt#L105)　105
- [apps/android/app/src/main/java/sh/nia/android/ui/ImageViewer.kt](../../../apps/android/app/src/main/java/sh/nia/android/ui/ImageViewer.kt#L63)　63, 123, 128
- [apps/android/app/src/main/java/sh/nia/android/ui/TerminalScreen.kt](../../../apps/android/app/src/main/java/sh/nia/android/ui/TerminalScreen.kt#L97)　97, 428
- [apps/android/app/src/main/java/sh/nia/android/voice/VoiceControls.kt](../../../apps/android/app/src/main/java/sh/nia/android/voice/VoiceControls.kt#L193)　193
- [apps/android/app/src/main/java/sh/nia/android/voice/VoiceStageScreen.kt](../../../apps/android/app/src/main/java/sh/nia/android/voice/VoiceStageScreen.kt#L278)　278, 288, 393, 397
- [apps/ios/Nia/Cloud/OnboardingViewController.swift](../../../apps/ios/Nia/Cloud/OnboardingViewController.swift#L611)　611
- [apps/ios/Nia/Companions/TerminalKeyBar.swift](../../../apps/ios/Nia/Companions/TerminalKeyBar.swift#L91)　91, 128, 132
- [apps/ios/Nia/Companions/TerminalViewController.swift](../../../apps/ios/Nia/Companions/TerminalViewController.swift#L21)　21
- [apps/ios/Nia/Composer/ComposerBar.swift](../../../apps/ios/Nia/Composer/ComposerBar.swift#L496)　496, 497, 591, 598
- [apps/ios/Nia/Design/BrandMarks.swift](../../../apps/ios/Nia/Design/BrandMarks.swift#L84)　84, 85, 396
- [apps/ios/Nia/Design/EdgeFade.swift](../../../apps/ios/Nia/Design/EdgeFade.swift#L14)　14
- [apps/ios/Nia/Design/StatusGlyph.swift](../../../apps/ios/Nia/Design/StatusGlyph.swift#L5)　5, 6, 7, 8, 9, 11, 61, 62, 63, 65, 264
- [apps/ios/Nia/Design/Wallpaper.swift](../../../apps/ios/Nia/Design/Wallpaper.swift#L310)　310, 319, 320
- [apps/ios/Nia/Session/ModelPickerViewController.swift](../../../apps/ios/Nia/Session/ModelPickerViewController.swift#L659)　659, 661, 734, 735, 737
- [apps/ios/Nia/Session/SessionViewController.swift](../../../apps/ios/Nia/Session/SessionViewController.swift#L307)　307, 312
- [apps/ios/Nia/Shell/PairingViewController.swift](../../../apps/ios/Nia/Shell/PairingViewController.swift#L101)　101
- [apps/ios/Nia/Threads/SessionListController.swift](../../../apps/ios/Nia/Threads/SessionListController.swift#L333)　333, 341, 349
- [apps/ios/Nia/Transcript/ImageViewer.swift](../../../apps/ios/Nia/Transcript/ImageViewer.swift#L22)　22
- [apps/ios/Nia/Transcript/RowView.swift](../../../apps/ios/Nia/Transcript/RowView.swift#L543)　543, 551, 552, 555
- [apps/ios/Nia/Transcript/ToolViews.swift](../../../apps/ios/Nia/Transcript/ToolViews.swift#L255)　255
- [apps/ios/Nia/Voice/VoiceControls.swift](../../../apps/ios/Nia/Voice/VoiceControls.swift#L49)　49
- [apps/ios/Nia/Voice/VoiceStageViewController.swift](../../../apps/ios/Nia/Voice/VoiceStageViewController.swift#L41)　41, 44

## 纯透明占位（不影响色相）

57 个文件，139 行。

- [apps/zgx/ui/ds/activity.luau](../../../apps/zgx/ui/ds/activity.luau#L738)　738, 739, 740, 1102, 1103, 1109
- [apps/zgx/ui/ds/badge.luau](../../../apps/zgx/ui/ds/badge.luau#L224)　224, 257
- [apps/zgx/ui/ds/button.luau](../../../apps/zgx/ui/ds/button.luau#L37)　37
- [apps/zgx/ui/ds/code_editor.luau](../../../apps/zgx/ui/ds/code_editor.luau#L2578)　2578, 2690, 2692, 3363
- [apps/zgx/ui/ds/command_palette.luau](../../../apps/zgx/ui/ds/command_palette.luau#L671)　671, 1608, 2201
- [apps/zgx/ui/ds/composer.luau](../../../apps/zgx/ui/ds/composer.luau#L609)　609, 2240, 2373, 2671
- [apps/zgx/ui/ds/composer_ask.luau](../../../apps/zgx/ui/ds/composer_ask.luau#L149)　149, 154
- [apps/zgx/ui/ds/composer_cargo.luau](../../../apps/zgx/ui/ds/composer_cargo.luau#L683)　683, 790
- [apps/zgx/ui/ds/composer_context.luau](../../../apps/zgx/ui/ds/composer_context.luau#L61)　61, 240, 360
- [apps/zgx/ui/ds/composer_dock.luau](../../../apps/zgx/ui/ds/composer_dock.luau#L334)　334, 337, 688, 748, 1037
- [apps/zgx/ui/ds/composer_mentions.luau](../../../apps/zgx/ui/ds/composer_mentions.luau#L492)　492
- [apps/zgx/ui/ds/context_menu.luau](../../../apps/zgx/ui/ds/context_menu.luau#L568)　568, 627
- [apps/zgx/ui/ds/date_picker.luau](../../../apps/zgx/ui/ds/date_picker.luau#L277)　277
- [apps/zgx/ui/ds/delegation.luau](../../../apps/zgx/ui/ds/delegation.luau#L134)　134, 265, 267, 268
- [apps/zgx/ui/ds/dialog.luau](../../../apps/zgx/ui/ds/dialog.luau#L149)　149
- [apps/zgx/ui/ds/dropdown.luau](../../../apps/zgx/ui/ds/dropdown.luau#L378)　378, 398, 1410, 1487, 1495, 1860
- [apps/zgx/ui/ds/emoji_picker.luau](../../../apps/zgx/ui/ds/emoji_picker.luau#L284)　284, 399, 439, 488
- [apps/zgx/ui/ds/field.luau](../../../apps/zgx/ui/ds/field.luau#L286)　286
- [apps/zgx/ui/ds/file_tree.luau](../../../apps/zgx/ui/ds/file_tree.luau#L2264)　2264, 2840
- [apps/zgx/ui/ds/file_viewer.luau](../../../apps/zgx/ui/ds/file_viewer.luau#L893)　893, 1274, 1398
- [apps/zgx/ui/ds/git.luau](../../../apps/zgx/ui/ds/git.luau#L614)　614, 1085, 1087
- [apps/zgx/ui/ds/icon_button.luau](../../../apps/zgx/ui/ds/icon_button.luau#L32)　32, 36
- [apps/zgx/ui/ds/layout.luau](../../../apps/zgx/ui/ds/layout.luau#L174)　174
- [apps/zgx/ui/ds/lightbox.luau](../../../apps/zgx/ui/ds/lightbox.luau#L989)　989, 1727, 1754, 1835, 1836, 1837
- [apps/zgx/ui/ds/markdown.luau](../../../apps/zgx/ui/ds/markdown.luau#L1765)　1765
- [apps/zgx/ui/ds/math.luau](../../../apps/zgx/ui/ds/math.luau#L209)　209
- [apps/zgx/ui/ds/mention_launcher.luau](../../../apps/zgx/ui/ds/mention_launcher.luau#L324)　324, 418
- [apps/zgx/ui/ds/menu.luau](../../../apps/zgx/ui/ds/menu.luau#L147)　147, 208
- [apps/zgx/ui/ds/mermaid.luau](../../../apps/zgx/ui/ds/mermaid.luau#L288)　288
- [apps/zgx/ui/ds/model_picker.luau](../../../apps/zgx/ui/ds/model_picker.luau#L364)　364, 511, 664
- [apps/zgx/ui/ds/select.luau](../../../apps/zgx/ui/ds/select.luau#L130)　130, 135
- [apps/zgx/ui/ds/session_lanes.luau](../../../apps/zgx/ui/ds/session_lanes.luau#L85)　85, 133, 274, 349
- [apps/zgx/ui/ds/settings.luau](../../../apps/zgx/ui/ds/settings.luau#L269)　269, 720, 835
- [apps/zgx/ui/ds/sidebar.luau](../../../apps/zgx/ui/ds/sidebar.luau#L1085)　1085, 1417, 3649
- [apps/zgx/ui/ds/split_button.luau](../../../apps/zgx/ui/ds/split_button.luau#L44)　44
- [apps/zgx/ui/ds/stepper.luau](../../../apps/zgx/ui/ds/stepper.luau#L69)　69
- [apps/zgx/ui/ds/surface.luau](../../../apps/zgx/ui/ds/surface.luau#L11)　11
- [apps/zgx/ui/ds/text_field.luau](../../../apps/zgx/ui/ds/text_field.luau#L92)　92, 274, 278
- [apps/zgx/ui/ds/tile.luau](../../../apps/zgx/ui/ds/tile.luau#L138)　138
- [apps/zgx/ui/ds/toggle_button.luau](../../../apps/zgx/ui/ds/toggle_button.luau#L24)　24, 28
- [apps/zgx/ui/ds/tool_detail.luau](../../../apps/zgx/ui/ds/tool_detail.luau#L420)　420, 753
- [apps/zgx/ui/ds/transcript.luau](../../../apps/zgx/ui/ds/transcript.luau#L415)　415, 606, 664, 665, 666, 2607
- [apps/zgx/ui/ds/user_message.luau](../../../apps/zgx/ui/ds/user_message.luau#L377)　377, 378, 387
- [apps/zgx/ui/screens/panel/browser_suggest.luau](../../../apps/zgx/ui/screens/panel/browser_suggest.luau#L723)　723
- [apps/zgx/ui/screens/panel/home.luau](../../../apps/zgx/ui/screens/panel/home.luau#L653)　653
- [apps/zgx/ui/screens/settings/pairing_code.luau](../../../apps/zgx/ui/screens/settings/pairing_code.luau#L228)　228, 230, 231, 232
- [apps/zgx/ui/screens/settings/search.luau](../../../apps/zgx/ui/screens/settings/search.luau#L376)　376
- [apps/zgx/ui/screens/shell/page.luau](../../../apps/zgx/ui/screens/shell/page.luau#L216)　216, 1685
- [apps/zgx/ui/screens/shell/project_editor.luau](../../../apps/zgx/ui/screens/shell/project_editor.luau#L363)　363, 366
- [apps/zgx/ui/screens/shell/session_tabs.luau](../../../apps/zgx/ui/screens/shell/session_tabs.luau#L376)　376, 545, 674
- [apps/zgx/ui/screens/shell/updates.luau](../../../apps/zgx/ui/screens/shell/updates.luau#L435)　435, 437, 438, 918
- [apps/zgx/ui/templates/nia-v2/ds/sidebar.luau](../../../apps/zgx/ui/templates/nia-v2/ds/sidebar.luau#L1004)　1004, 1327, 3480
- [apps/zgx/ui/templates/nia-v2/screens/panel/init.luau](../../../apps/zgx/ui/templates/nia-v2/screens/panel/init.luau#L915)　915
- [apps/zgx/ui/templates/nia-v2/screens/shell/page.luau](../../../apps/zgx/ui/templates/nia-v2/screens/shell/page.luau#L744)　744
- [apps/zgx/ui/templates/nia-v3/ds/sidebar.luau](../../../apps/zgx/ui/templates/nia-v3/ds/sidebar.luau#L1047)　1047, 1367, 3528
- [apps/zgx/plugins-dev/focus/init.luau](../../../apps/zgx/plugins-dev/focus/init.luau#L39)　39
- [apps/zgx/plugins-dev/ping/init.luau](../../../apps/zgx/plugins-dev/ping/init.luau#L51)　51

## 设计系统的固定默认值与基础色阶引用

2 个文件，71 行。

- [apps/zgx/ui/ds/tokens.luau](../../../apps/zgx/ui/ds/tokens.luau#L11)　11, 120, 123, 130, 131, 192, 231, 232, 329, 330, 331, 332, 333, 334, 381, 382, 383, 384, 385, 386, 387, 413, 463, 472, 550, 609, 617, 619, 620, 621, 622, 623, 700, 704, 755, 756, 757
- [apps/zgx/ui/templates/nia-v2/ds/tokens.luau](../../../apps/zgx/ui/templates/nia-v2/ds/tokens.luau#L11)　11, 61, 64, 71, 72, 131, 170, 171, 268, 269, 270, 271, 272, 273, 320, 321, 322, 323, 324, 325, 326, 352, 402, 411, 484, 541, 549, 551, 552, 553, 554, 555, 632, 636
