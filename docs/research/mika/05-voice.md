# 05　实时语音，用户插话时究竟应该停什么

[调研索引](README.md) · [上一篇 · 渠道](04-channels.md) · [可视化对照](show-me-mika.html#voice)

> **决策建议**　Nia 已有实时通话的传输与控制能力。优先做一条「指定 Bot → 查进度 → 确认开单 → 插话 → 挂断后收到结果」的路径。先验证语音身份、工单关联和回报连续性，再考虑多语音供应商或自建级联。

## 1. 先分清三类语音体验

| 体验 | Mika 的入口 | 哪一层在做决定 |
| --- | --- | --- |
| 按住说、语音输入 | [VoiceInput.kt:27–56](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/VoiceInput.kt#L27-L56)、[VoiceInput.kt:102–145](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/VoiceInput.kt#L102-L145)、[HoldToTalk.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/HoldToTalk.kt#L1) | 识别源和录音会话产出文本，可由普通输入流程继续。录音结束不等于持续通话 |
| 应用内与助理交谈 | [VoiceCallController.kt:304–335](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/ui/VoiceCallController.kt#L304-L335)、[VoiceCallController.kt:350–400](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/ui/VoiceCallController.kt#L350-L400) | 可以选标准级联或实时模型，两者共享通话控制和前台任务工具。本文主体 |
| 替用户打电话 | [DeskPrompt.kt:51–55](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskPrompt.kt#L51-L55)、[CascadeEngine.kt:151–192](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeEngine.kt#L151-L192) | 有独立简报、对方、回声尾部和电话用参数。不要把外拨的填充话术和调优值套在应用内 |

通话归属由 [VoiceCallConversation.kt:3–11](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallConversation.kt#L3-L11) 选择。从子任务页进入时回到派活的父会话，空白页先领一个 ID。[VoiceCatalog.kt:219–247](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/model/VoiceCatalog.kt#L219-L247) 的 resolvedEngine 优先显式选择；未设时已有 realtime 配置则取 Realtime，否则走 Standard。电话另有 resolvedCallEngine。没有依据说每一通都走同一家语音服务。

## 2. 同一套通话状态，两条音频路径

```mermaid
flowchart TB
  Mic[麦克风 PCM] --> S[VoiceCallSession]
  S -->|标准| V[本地端点检测与预录]
  V --> ASR[STT 最终文本]
  ASR --> B[LlmBrain 含每轮背景]
  B --> T[按句切分与 TTS]
  S -->|实时| D[WebSocket 语音模型]
  D -->|语音 / 转写 / 工具事件| E[统一事件处理]
  T --> E
  B -->|函数调用| E
  E --> P[分代播放队列]
  E --> G[当轮原话核对]
  G --> X[VoiceDeskBridge]
  X --> H[同一任务账本与后台执行]
  H -->|汇报或文字兜底| X
```

### 2.1 先连通，再开放对话

[VoiceCallSession.kt:29–35](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L29-L35)、[VoiceCallSession.kt:245–294](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L245-L294) 的单次尝试先等前台可用、检查系统通话占用，申请音频焦点并连接服务。随后 MicCheck，采集回退、检测、启动播放、解除供应商静音、接通提示与一次问候，最后 Active。失败、挂断和重试都要释放录音、播放、焦点与连接。[VoiceCallSession.kt:348–374](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L348-L374) 分别跑采集、播音、轮次状态、可选空闲超时与来电检测，单独收集供应商事件。接通问候不能计入用户提问的首个有效答复。

[VolcRealtimeProtocol.kt:49–71](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeProtocol.kt#L49-L71) 定义应用侧常用输入 16 kHz、输出 24 kHz。单声道 s16le 输入每 20 ms 是 320 个采样、640 字节。[VoiceCallSession.kt:512–540](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L512-L540) 分帧、限速，静音时把采样替换为零。供应商要求可以不同。例如 [VolcRealtimeClient.kt:168–176](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeClient.kt#L168-L176)、[VolcRealtimeClient.kt:258–264](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeClient.kt#L258-L264) 在 OpenAI 分支从 16k 升到 24k。设备采集、传输、实际播放三个时钟需要分别看。

### 2.2 Standard，听、想、说三个环节

- **听。** [CascadeEngine.kt:48–76](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeEngine.kt#L48-L76) 分用途选择支持通话的识别器；[CascadeEngine.kt:152–174](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeEngine.kt#L152-L174) 预热 STT，用所选思考模型和评判模型建 LlmBrain，注入之前轮次。[UtteranceDetector.kt:12–34](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/UtteranceDetector.kt#L12-L34)、[UtteranceDetector.kt:55–94](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/UtteranceDetector.kt#L55-L94) 跟踪背景噪声，起说与保持有不同门槛。类默认最小语音 120 ms，插话 360 ms，预录 300 ms，单句上限 30 秒。预录把判定前的音节补回来。[VoiceCatalog.kt:226–231](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/model/VoiceCatalog.kt#L226-L231)、[VoiceCatalog.kt:256–260](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/model/VoiceCatalog.kt#L256-L260) 默认停顿 1,500 ms、允许插话，可配。这个停顿可能主导体感，不能与实时模型服务端 VAD 混用。
- **想。** [CascadeVoiceSession.kt:145–170](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeVoiceSession.kt#L145-L170) 播音且禁用插话就不把回流当新话，允许插话时用较严格阈值。[CascadeVoiceSession.kt:254–285](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeVoiceSession.kt#L254-L285) 检出起点先打断旧答，创建 FeedRecorder，喂预录，异步收 STT Final。[CascadeVoiceSession.kt:309–352](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeVoiceSession.kt#L309-L352) 依序消费识别结果。当用户又开口，较旧结果先暂存，等当前句结束一起送，减少半句引发的过早回答。纯标点不形成有效请求。
- **说。** [CascadeVoiceSession.kt:529–574](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeVoiceSession.kt#L529-L574) 让流式文本经 SentenceSplitter 进入合成队列，末尾 flush，播放和生成可重叠。[CascadeEngine.kt:171–190](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeEngine.kt#L171-L190) 在这条装配里，应用内用分段合成后解析 WAV，speakStream 另限 Phone 用途。不能把“边出字边按句合成”说成应用内每家 TTS 都逐帧输出。
- **工具回来晚了。** 同文件把每次工具调用映射到独立 callId 和等待对象。回答被打断时转记 orphanedTools，[CascadeVoiceSession.kt:207–223](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeVoiceSession.kt#L207-L223) 迟到结果可走 brain.lateResult，作为新一轮解释。汇报另排队。用户打断一句话后，原来委托的事情仍需有下文。

### 2.3 Realtime，服务端同时生成音频、转写和函数调用

[CallVoiceProfiles.kt:18–29](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/CallVoiceProfiles.kt#L18-L29) 与 [VoiceCallController.kt:350–377](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/ui/VoiceCallController.kt#L350-L377) 展示真实分支。实时模型没有标准链每轮插尾注的机会，开场只按最近用户话语取一次背景，最多 4,000 字符，见 [VoiceCallController.kt:459](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/ui/VoiceCallController.kt#L459)。任务变更再走前台汇报。因此用户问“现在呢”时，若背景已旧，Nia 需要给出主动读当前工单的能力。

| 实现 | 连接与消息组织 | 应用负责什么 |
| --- | --- | --- |
| Volc Duplex | [VolcRealtimeClient.kt:117–145](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeClient.kt#L117-L145)、[VolcRealtimeProtocol.kt:83–104](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeProtocol.kt#L83-L104) | 等服务端创建/配置就绪，装入口语前台提示、能力与任务工具，转换为统一事件 |
| OpenAI Realtime 分支 | [OpenAiCallProtocol.kt:83–105](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/OpenAiCallProtocol.kt#L83-L105)、[VolcRealtimeClient.kt:411–430](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeClient.kt#L411-L430) | 配置音频、转写与 server_vad，把事件名转成公共类型，按 call ID 送回工具结果。一个批次见 [VolcRealtimeClient.kt:726–757](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeClient.kt#L726-L757) |
| Gemini Live | [GeminiLiveRealtime.kt:63–91](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/vendors/GeminiLiveRealtime.kt#L63-L91)、[GeminiLiveRealtime.kt:410–465](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/vendors/GeminiLiveRealtime.kt#L410-L465) | 单独的 setup 与函数声明，按调用回 toolResponse，处理打断与音频内容。复用上层会话 |

三条路径共享的核心是 [CallRealtimeProvider.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/CallRealtimeProvider.kt#L1)、[VolcRealtimeClient.kt:70–100](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/VolcRealtimeClient.kt#L70-L100) 的音频、转写、说话状态、函数、取消、失败等事件。即便类型名含有厂商名，应用内实现也可能复用该类型。以上只描述固定版本客户端实际构造的消息，未声称远端服务今天一定接受所有组合。

## 3. 最关键的竞态，模型先想动手，转写还没来

```mermaid
sequenceDiagram
    participant P as 语音模型
    participant S as VoiceCallSession
    participant G as VoiceCallRequest
    participant B as VoiceDeskBridge
    participant W as 工具执行器
    P->>S: UserSpeaking
    S->>S: 播放旧代失效，进入等待转写
    P->>S: FunctionCall 先到
    S->>S: 暂存，最多等待 3000 ms
    P->>S: 当前完整 final
    S->>G: 登记可用转写并核对 words
    alt 通过
        G-->>S: 替换成整句
        S->>B: 允许的工具与参数
        B->>W: 再查任务账本和动作状态
        W-->>P: 经 bridge 回传工具回执
    else 失败
        S-->>P: 拒绝本次调用，请用户重新说
    end
```

[VoiceCallSession.kt:394–414](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L394-L414)、[VoiceCallSession.kt:435–461](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L435-L461)、[VoiceCallSession.kt:497–510](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L497-L510)、[VoiceCallSession.kt:614–625](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L614-L625) 需要连看。超时释放只是送去检查。开始下一轮也先处理上一轮扣住的请求，再重置原话。转写要同时是 final、complete、当前轮、没有更早未决转写才登记。没有 words 的调用仍会到执行器，读结果和要求原话的写操作分别由其规则处理。

[VoiceCallRequest.kt:35–100](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallRequest.kt#L35-L100) 对有原话的调用拒绝重复 callId，以 DeskWords 匹配当前转写，成功时用可信整句替换模型复述。留最近 16 个放行文本，取消只认最近的。[VoiceCallRequest.kt:115–128](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallRequest.kt#L115-L128) 对归一化文字求最长公共连续片段，至少 4 个字符且覆盖当前话语 80% 才判为回声，窗口容量 [VoiceCallRequest.kt:6](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallRequest.kt#L6) 为 500 字符。它能减少助理复述任务又触发派单，短词“好”“停”仍需单独处理，也可能误伤真正的复述。

**例外值得明确。** 服务端从未提供过转写、但用户确实开过口时，offer 可以接受模型给的非空原话。出现过转写信号后规则更严。Nia 涉及代码写入、发送、发布时应关闭这类宽松回退。没有可核对的用户最终文本时只展示待确认草稿。[VoiceDeskBridge.kt:64–84](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceDeskBridge.kt#L64-L84) 对过长 words 整个拒绝，其余部分字符串字段限长。避免截掉句尾否定词的思路值得沿用。

## 4. 别让被打断的播报消失

- **扬声器层。** UserSpeaking 或 AssistantInterrupted 让 queue.invalidate，调用 interruptPlayback。[VoiceCallSession.kt:542–558](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallSession.kt#L542-L558) 在实际写入前与更新电平前都核对块是否仍属当前代。[VoiceCallAudio.kt:166–193](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallAudio.kt#L166-L193) 负责底层播放。清队列处理不了已经被消费协程取走的块，代次检查可以挡住其中的迟到块。
- **模型层。** [CascadeVoiceSession.kt:458–488](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/cascade/CascadeVoiceSession.kt#L458-L488) 在级联模式取消被打断的回答。[CallPlaybackTruncation.kt:1–38](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/CallPlaybackTruncation.kt#L1-L38) 能按已听帧数算服务端截断位置，调用点可见 [CallPcmBridge.kt:166–183](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/calls/CallPcmBridge.kt#L166-L183)。应用内 VoiceCallSession 这里能确认的是本地停播，不能据另一路代码推断所有服务端历史同步截断。
- **业务层。** [VoiceDeskBridge.kt:37–62](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceDeskBridge.kt#L37-L62) 按连接生命周期接管 FrontDesk，并直接回传派单结果。[VoiceDeskBridge.kt:86–98](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceDeskBridge.kt#L86-L98) 发送 notice 后等播放回调，半途打断会抛取消，由 [FrontDesk.kt:219–248](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/FrontDesk.kt#L219-L248) 改交其他入口或记录。不能用“调用了播放接口”替代“用户听到了”。
- **记录层。** [VoiceCallTranscript.kt:101–149](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voicecall/VoiceCallTranscript.kt#L101-L149) 逐轮写回，关闭时等待写手再补齐，纯问候和无答无任务的空轮不作为聊天气泡。带任务 ID 的用户轮即使没有语音回复也有保留价值。

## 5. Nia 已经有的语音栈

| 层 | 现状 | 复用判断 |
| --- | --- | --- |
| 桌面听写 | [lib.rs:1–14](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/voice/src/lib.rs#L1-L14)、[dictation.rs:263–286](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/apps/zgx/src/dictation.rs#L263-L286) 本地识别与模型管理 | 可作为可编辑文字入口，不能据此判断桌面已提供完整 Bot 通话按钮 |
| 实时媒体 | [lib.rs:1–13](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/voice-media/src/lib.rs#L1-L13)、[lib.rs:605–625](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/voice-media/src/lib.rs#L605-L625) 原生 helper 接口；[CodexVoicePeer.swift:1–15](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/apps/ios/Nia/Voice/CodexVoicePeer.swift#L1-L15)、[VoicePeer.kt:1–30](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/apps/android/app/src/main/java/sh/nia/android/voice/VoicePeer.kt#L1-L30) 移动原生 WebRTC | 复用媒体归属和焦点处理，避免将原始 PCM 经工单或会话同步 |
| 共享控制 | [voice.rs:398–422](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/mobile/src/client_ffi/voice.rs#L398-L422)、[lib.rs:191–233](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/voice-session/src/lib.rs#L191-L233)、[lib.rs:282–362](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/voice-session/src/lib.rs#L282-L362) 先查兼容能力，再准备媒体、取得 lease、挂 owner、心跳、SDP 协商和确认 | [remote.rs:8–10](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/proto/src/voice/remote.rs#L8-L10) 心跳 5 秒、租期 15 秒。媒体所有权只负责通话，不能代替 Bot 授权 |
| 执行主机 | [voice_remote.rs:135–171](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/rpc/voice_remote.rs#L135-L171)、[realtime.rs:362–402](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/harness/src/codex/realtime.rs#L362-L402) 检查占用与资格，路径对 provider、账号和配置有要求 | 不能假设每家 harness 都有同类实时能力 |
| 编排会话 | [voice_chat.rs:11–81](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/rpc/voice_chat.rs#L11-L81)、[voice_chat.rs:109–136](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/rpc/voice_chat.rs#L109-L136) 每主机复用无项目的编排会话，空闲时条目达到 1,000 下次可换段并继承 thread，运行中先复用 | [realtime.rs:15–17](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/harness/src/codex/realtime.rs#L15-L17)、[realtime.rs:483–505](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/harness/src/codex/realtime.rs#L483-L505) 已要求简短口语与 MCP 委派，不能推断就是当前 Bot |
| 文档 | [realtime.rs:531–565](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/harness/src/codex/realtime.rs#L531-L565) 将完成的 transcriptSegment 标准化，[voice.rs:1–43](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/doc/src/voice.rs#L1-L43) 按 session 和 item 去重写最终文本 | 保持转写与命令分离。相同内容不同轮可保留，同一 item 重放不重复写 |

**缺口在权限和归属。** [sessions.rs:4227–4249](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/sessions.rs#L4227-L4249)、[sessions.rs:4439–4459](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/sessions.rs#L4439-L4459) 按 home chat 找 bot_id。[tools.rs:1397–1409](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/mcp/src/tools.rs#L1397-L1409) 的 Bot 工具依赖 origin.bot_id。语音主机的 projectless chat 自动获得整个 Bot 工具集这一点，没有上述代码支持。不能在提示词里写“你是某 Bot”就当作已经完成权限绑定。

## 6. Nia Bot 语音桥方案

### 最小安全路径

1. 从一个明确 Bot 进入，展示主机、Bot 名、允许项目与当前通话用途。引擎校验用户和设备，建立短期映射 `voiceSession + generation → botId + actor + allowedActions`，避免直接把编排 chat 注册为永久 home。切换 Bot 先解除旧映射，复用语音线程时隔离旧 Bot 上下文；无法做到则开独立线程。
2. 增加窄接口读取有权限的工单快照、创建草案、提交通话中已确认的指令。查询不要求模型猜进度。关联 `sessionId / itemId / callId / utteranceRevision` 和工单 trigger。只认可当前用户 final，迟到或只有助手转写则不执行。有歧义先展示项目和动作。审批回原生受信任界面。
3. 句子“把测试挂掉的问题修一下，先别提交”保留整句，主会话补验收条件，先说「我会保留不提交的要求」，落单后再给编号。用户插话“等等，先只查原因”立即停播，明确定位旧单，发送带回执的 steer。若 worker 已产生改动，报告已发生的事实，不能口头承诺已撤销。
4. 用 `reportId + target + generation` 管理待播、开始、确认结束、打断转文字。底层若只给整句生成结束、无播放确认，保守记录为已生成，结果仍落主会话。静音和挂断不隐式取消工单，明确取消再按当前权限和 attempt 校验。
5. 关闭先收回语音写权限和媒体，清除未提交草案或明确保留待确认状态。已受理票继续跟踪，回报归当前有效 home。Codex 不可用时退回普通输入或本地听写。只有真实需求验证多厂商覆盖不足后，再考虑像 Mika 一样的独立级联实现。

### 验收与指标

| 回放 | 期望 |
| --- | --- |
| 工具先到、partial 后改口、旧 final 跨轮抵达 | 不会依据半句、旧句发起写操作 |
| 麦克风听到助手自己的“删掉分支” | 不起新单，不接受批准 |
| 先听到半句回报就插话 | 旧音频不再继续，完整结论可在文字页找到 |
| 用户连说两次相同文本，供应商又重放一个 callId | 不同用户轮允许区分，同一授权意图最多执行一次 |
| 通话换主机、过期 lease、丢心跳、来电 | 旧代不能再写，媒体释放，已受理工单可追踪 |
| 换脑与挂断同时发生 | 终态送达有效主会话，不发给旧 Bot 或其他渠道 |

分开测接通耗时、停说到 final、停说到第一帧有效答案、插话到最后一个旧音频采样、派单到回执、播报中断后可找回比例。级联模式另测端点等待、STT、首段文本、首段 TTS；实时模式看服务端断句、下行首包、播放队列和工具等待。不要把接通音、问候、识别半句或已生成未播放的音频记作成功响应。

用例入口 [VoiceCallSessionTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/test/java/com/wangzan101/mika/voicecall/VoiceCallSessionTest.kt#L1)、[VoiceCallRequestTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/test/java/com/wangzan101/mika/voicecall/VoiceCallRequestTest.kt#L1)、[VoiceDeskBridgeTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/test/java/com/wangzan101/mika/voicecall/VoiceDeskBridgeTest.kt#L1)、[VoiceReplyCancellationTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/test/java/com/wangzan101/mika/voice/cascade/VoiceReplyCancellationTest.kt#L1)、[lib.rs:516–626](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/voice-session/src/lib.rs#L516-L626)、[remote.rs:417–455](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/voice/remote.rs#L417-L455)。以上为源码推演与拟议验收，未启动麦克风或接入真实通话。
