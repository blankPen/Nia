# Nia 桌面预览

独立的 Tauri v2、React、TypeScript、Vite 工程。旧版仍在 ../zgx。应用标识为 sh.nia.desktop.preview。开发模式接受场景链接。桌面可连接独立的预览引擎，打开真实会话并归档、恢复或删除 Issue。

## 启动与验证

从本目录运行，当前已验证 Node 26、Rust 1.96、macOS arm64 和本机 Chrome。其他系统预先安装 Playwright Chromium，或用 NIA_BROWSER_CHANNEL 指定浏览器通道。

```sh
npm ci
npm run dev
npm run desktop
npm test
npm run test:window
npm run tauri -- build --debug --no-bundle -- --locked
```

前两种启动方式各自长期运行，按需选用。desktop 在环回接口动态分配端口，Vite 与桌面进程共享同一地址。Playwright 和 Vite 缓存按工程目录隔离。窗口测试须有图形会话，依次从内嵌资源和 Vite 加载相同根组件。测试进程只操作自己的窗口。

浏览器打开 Vite 输出的地址会看到「Nia 桌面预览」和示例入口。启动时显示「正在启动 Nia…」，预览模块加载失败时可直接重载页面。用真实引擎打开桌面后，如果左栏显示 “No sessions in this workspace.”，可以点击 “New chat” 创建第一个预览会话，或用浏览器示例验证已有会话界面。

## 预览引擎

在仓库根目录构建 `cargo build --locked -p nia --bin nia-engine`。从本目录启动时，把该命令输出的引擎路径传给 `NIA_PREVIEW_ENGINE`。

```sh
NIA_PREVIEW_ENGINE=/path/to/nia-engine npm run desktop
NIA_PREVIEW_TEST_ENGINE=/path/to/nia-engine npm run test:window
cd src-tauri
NIA_PREVIEW_TEST_ENGINE=/path/to/nia-engine cargo test --locked --test engine -- --include-ignored
```

开发启动默认在本 worktree 的 .nia-preview/new/data 保存工作区。可用 NIA_PREVIEW_ROOT 更换根目录。引擎选择可用环回端口并把实际端口写入 ipc-port。预览端口的回退范围避开现有安装的默认端口。Tauri 从同一工作区读取认证材料，核对 EngineInfo 和 EngineReady。窗口退出后引擎遵循原有后台生命周期。预览使用 Development 工作区与本地测试配置，配对和正式安装路径在迁移后续阶段接入。

开发和内嵌资源的窗口测试均可选带真实引擎。测试用全新的临时数据目录写入 Bot 与 Issue，经界面归档、恢复再删除，核对引擎磁盘状态后停止引擎。窗口需用新凭据重连并显示重启后的 Bot，最后关闭测试进程。引擎集成测试用两份数据和模板验证首选端口占用、重复连接与插件消息隔离。

真实 WebView 测试确认次级窗口的状态请求被拒绝。主窗口 IPC 允许读取状态、请求重连、读取会话、Bot 和 Issue，以及归档和删除本地 Issue。Rust 通过现有 nia-rpc 和 nia-launch 调用后台进程。快照订阅由宿主管理，连接结束时清除旧数据。新连接会重新请求快照。归档和删除各发一次命令，界面从引擎推送更新。

## 会话窗口

连接预览引擎后，侧栏从 WatchChats 读取普通会话。会话地址使用 #/session/<id>，刷新和前进后退沿用同一会话 ID。侧栏默认宽 272 px，拖动范围 242–400 px，双击边缘复位。同源页面刷新会恢复已选宽度。点击会话后，沿用旧版 WatchDocMessages 的尾部预览和历史补齐协议。Rust 用 nia-doc 合并重置帧与增量。历史索引补齐后，WebView 按可见区域请求消息正文。切换或关闭窗口会释放原订阅。

长会话只挂载可见消息和附近的少量消息。初次打开定位到最新消息，补齐上方历史时保持当前阅读位置。实时回复只在视图已停在底部时自动跟随，阅读历史时可以点击 “Jump to latest” 返回底部。切换会话后的阅读位置恢复和发送动画仍待接入。[TanStack Virtual 会话定位](https://tanstack.com/virtual/latest/docs/chat)

正文复用 nia-markdown。用户消息保留段内换行，代理回复在流式更新时增量解析，结束时使用最终解析结果。React 渲染标题、列表、引用、表格、行内格式和代码块。代码块共享折行设置，可复制所显示的代码，复制内容不带最后一个换行。桌面剪贴板写入由 Tauri 官方插件提供。[Tauri 剪贴板权限](https://v2.tauri.app/plugin/clipboard/)

会话正文保留工具和文本的顺序。连续工具调用收进同一个活动组，运行时默认展开，结束后默认折叠。工具行提供状态、展开、命令输出尾部、退出码和文件改动。完整输出按需向运行设备读取，旧记录中的输出和 diff 引用沿用引擎的按需读取。私有工具在 Rust 侧过滤原始参数、输出和退出码。

工具结果图片、子代理面板、工具活动动效、链接打开、正文图片、公式排版和代码语法高亮仍待接入。

窄窗口的自动折叠、项目分组、侧栏宽度导入和跨开发端口持久化待接入。真实窗口回归先写入一条消息，再在窗口已经打开会话时通过引擎写入第二条。随后切到空会话检查两条消息都消失，再切回检查正文恢复。

## 输入与发送

在已有本地会话中输入文本即可发送。New chat 先展示引擎报告的已安装、已启用代理。选择代理后，首次发送创建本机会话，再把消息交给引擎。测试用 Mock 只在调试测试进程中开放。桌面预览需要引擎能访问选定代理的安装与登录配置。

普通 Enter 提交，Shift+Enter 换行。输入法正在合成时，Enter 由输入法处理。草稿按会话保存在预览工作区的 tauri-drafts.json。保存进行合并并在后台原子写入。引擎确认接收后，只清除这次发送的版本，期间新输入的文字会保留。失败保留草稿。连接中断导致接收状态不明时，提示先核对待发列表或正文。

文本走引擎待发队列。空闲时由引擎开始新轮次，有活跃轮次时会等待结束。待发列表和正文来自同一个会话的引擎订阅。待发条目支持编辑、移除、排序和按会话状态选择发送方式。编辑先向引擎取得租约，输入内容单独保存在预览工作区，重新编辑同一条消息的同一版本时可恢复。引擎在租约有效或需要复核时阻止该条消息自动发送。旧版草稿导入、附件和引用待接入。输入法测试覆盖合成事件，真实系统输入法仍需验收。

代理提问在原输入区显示，支持单选、多选、数字键、自由输入和上一题。原聊天草稿独立保留。审批展示请求内容，提供拒绝和单次允许。答案通过引擎已有的 RespondInput 命令回到这条请求，界面等待引擎确认题目结束。提交出错时保留已填答案。

## 浏览器场景

打开 Vite 输出的本地地址可直接选择 Issues 示例或流式回放。以下参数也可直接重放场景。Issue 沿用 apps/zgx/ui/tests/bot_issues.test.luau 的样例，归档及删除只改内存。刷新恢复起始状态。这里是功能预览，字体、图标、尺寸、交互和真实窗口都需对照旧版验收。

| 参数 | 验证范围 |
| --- | --- |
| `?scenario=VIS-SHELL&theme=dark.solid&viewport=1200x800` | 会话侧栏和路由。使用独立样例 |
| `?scenario=QUEUE-EDIT#/session/build` | 待发编辑、取消、拖动排序、移除和发送操作 |
| `?scenario=VIS-MARKDOWN#/session/markdown` | 富文本结构、代码折行和复制。使用独立样例 |
| `?scenario=VIS-HISTORY#/session/history` | 长列表、历史补齐时保留阅读位置、流式回复跟随。使用独立样例 |
| `?scenario=VIS-ACTIVITY#/session/activity` | 工具分组、运行状态、展开详情和读取失败后重试。使用独立样例 |
| `?scenario=VIS-INPUT#/session/input` | 问答分页、审批和失败重试。使用独立样例 |
| `?scenario=BOT-01&lang=zh-Hans&theme=dark.solid&viewport=1200x900` | 分组和键盘折叠。可加 state=loading、empty、error 或 focus |
| `?scenario=BOT-02&events=search:relay` | 查询、筛选。再加一个 events=Escape 可清除 |
| `?scenario=BOT-04` | 归档、还原和状态保留 |
| `?scenario=BOT-06` | 删除和对端 Issue 只读 |
| `?scenario=DEV-STREAM&clock=paused` | 单步、暂停和回放。可重复传 events 指定文本片段。与正式 PERF-STREAM 基准独立 |

## 工程边界

- 业务组件通过 props 和有类型的数据接口消费状态。桌面 API 留在 src/platform，业务模块之间不互相读取内部状态。
- src/scenarios 仅供开发预览。构建会拒绝输出包含预览模块的代码块。正式环境的包内容还需在应用打包后复查。
- 在仓库根目录用脚本生成[旧版采样](../../docs/tauri/README.md)，然后从本目录运行 `node tools/colors.mjs /path/to/theme.json`。CSS 变量沿用旧名，点改为连字符，缺失的模式输出 initial。当前只含颜色，其他令牌和宿主类型待接入。
- 单条回归可用 `npx playwright test -g BOT-04`。持续运行开发服务时也能跑热更新用例，其临时源码位于系统临时目录。Rust 和前端工程分别使用本目录内的 Cargo.lock 与 package-lock.json。
