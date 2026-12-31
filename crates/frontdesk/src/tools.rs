//! 前台工具定义、调用记录与原话校验。

use serde_json::{Value, json};

use crate::model::ToolSpec;

pub const BOT_TICKET_CREATE: &str = "bot_ticket_create";
pub const BOT_TICKET_UPDATE: &str = "bot_ticket_update";
pub const BOT_TICKET_LIST: &str = "bot_ticket_list";
pub const BOT_TICKET_GET: &str = "bot_ticket_get";
pub const BOT_TICKET_STEER: &str = "bot_ticket_steer";
pub const BOT_TICKET_ANSWER: &str = "bot_ticket_answer";
pub const BOT_TICKET_CANCEL: &str = "bot_ticket_cancel";
pub const BOT_PROJECT_LIST: &str = "bot_project_list";
pub const BOT_MEMORY_REMEMBER: &str = "bot_memory_remember";
pub const BOT_MEMORY_SEARCH: &str = "bot_memory_search";
pub const BOT_MEMORY_FORGET: &str = "bot_memory_forget";
pub const BOT_HISTORY_SEARCH: &str = "bot_history_search";
pub const BOT_REQUEST_GET: &str = "bot_request_get";
pub const BOT_REQUEST_PLAN: &str = "bot_request_plan";
pub const BOT_REQUEST_MATERIALIZE: &str = "bot_request_materialize";
pub const BOT_HEARTBEAT_SUBMIT: &str = "bot_heartbeat_submit";
pub const BOT_SKILL_LIST: &str = "bot_skill_list";
pub const BOT_SKILL_READ: &str = "bot_skill_read";
pub const BOT_SKILL_INSTALL: &str = "bot_skill_install";
pub const BOT_ASK_QUESTION: &str = "bot_ask_question";
pub const BOT_SCHEDULE_CREATE: &str = "bot_schedule_create";
pub const BOT_SCHEDULE_LIST: &str = "bot_schedule_list";
pub const BOT_SCHEDULE_UPDATE: &str = "bot_schedule_update";
pub const BOT_SCHEDULE_DELETE: &str = "bot_schedule_delete";
pub const BOT_SCHEDULE_RUN: &str = "bot_schedule_run";
pub const BOT_SCHEDULE_RUNS: &str = "bot_schedule_runs";

/// The scheduled-task tools, which a heartbeat turn is never offered.
pub fn is_schedule_tool(name: &str) -> bool {
    matches!(
        name,
        BOT_SCHEDULE_CREATE
            | BOT_SCHEDULE_LIST
            | BOT_SCHEDULE_UPDATE
            | BOT_SCHEDULE_DELETE
            | BOT_SCHEDULE_RUN
            | BOT_SCHEDULE_RUNS
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// 一次工具调用的完整记录，写进轮次账本。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRecord {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub output: String,
    pub is_error: bool,
    pub receipt: Option<String>,
}

fn spec(name: &str, description: &str, input_schema: Value) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: description.to_string(),
        input_schema,
    }
}

/// 原生前台可用的最小工具集。没有 shell、文件、子代理或外部 MCP。
pub fn bot_tools() -> Vec<ToolSpec> {
    vec![
        spec(
            BOT_REQUEST_GET,
            "读取本轮用户消息的已接收请求与当前规划（条目有稳定 itemId）。先看它，再决定是否需要提交规划或物化条目。",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        spec(
            BOT_REQUEST_PLAN,
            "首次且唯一一次为当前已接收请求提交结构化条目列表。每个条目写你理解到的目标、范围、项目（别名或 spaceId）、验收条件；sourceRef 是可选的定位线索（原话片段或转述），缺失或不逐字匹配都不阻塞。第一次被接受后，重试只能读回同一条目，不会重新编号。",
            json!({
                "type": "object",
                "properties": {
                    "requestId": { "type": "string" },
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "goal": { "type": "string" },
                                "scope": { "type": "string" },
                                "project": { "type": "string", "description": "项目别名或 spaceId" },
                                "acceptance": { "type": "string" },
                                "sourceRef": { "type": "string", "description": "可选定位线索：用户原话片段（本轮或更早）或 Bot 的转述" },
                                "branchSlug": { "type": "string" },
                                "completionPolicy": { "type": "string", "enum": ["worker-report", "verified-pull-request"], "description": "用户要求交付已验证、无需合并的 GitHub PR 时选 verified-pull-request：需要独立工作树和明确验收条件。仅调查、只读或普通执行选 worker-report。" }
                            },
                            "required": ["goal", "scope", "project", "acceptance"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["requestId", "items"],
                "additionalProperties": false
            }),
        ),
        spec(
            BOT_REQUEST_MATERIALIZE,
            "把当前请求规划中的一个 itemId 原子地物化成一张 Issue（先到先得，重复调用返回已有 Issue）。项目和原文引用由请求记录校验，不要另写新要求。",
            json!({
                "type": "object",
                "properties": { "requestId": { "type": "string" }, "itemId": { "type": "string" } },
                "required": ["requestId", "itemId"],
                "additionalProperties": false
            }),
        ),
        spec(
            BOT_TICKET_CREATE,
            "把用户明确要求的执行任务开成后台 Issue。用 title/brief/doneMeans 写清你理解到的需求（包括承接上一轮的指代），request 只是可选定位线索：可以引用本轮或更早的用户原话，也可以写转述，缺省时引擎用本轮用户消息；都会记下本轮消息与 requestId 作为溯源。",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "简短标题" },
                    "request": { "type": "string", "description": "可选定位线索：用户原话片段或转述，不要求逐字" },
                    "project": { "type": "string", "description": "项目别名或 spaceId" },
                    "brief": { "type": "string", "description": "背景与拆解（不含新要求）" },
                    "doneMeans": { "type": "string", "description": "可检查的验收条件" },
                    "branchSlug": { "type": "string", "description": "简短的英文 kebab-case 分支名" },
                    "completionPolicy": { "type": "string", "enum": ["worker-report", "verified-pull-request"], "description": "用户要求交付已验证、无需合并的 GitHub PR 时选 verified-pull-request：用独立工作树，PR 必须非草稿、无冲突，当前提交 CI 通过。不用于合并、发布或仅分析。" }
                },
                "required": ["title", "project"]
            }),
        ),
        spec(
            BOT_TICKET_UPDATE,
            "更新 Issue：状态流转与结果回填是 Bot 自己的决定，无本轮用户原话的轮次（worker 回报、巡检）也可调用。任意状态可流转到任意状态，包括把已完成/已取消的 Issue 重新设为 running（继续观察 worker）或 todo（重新排队派单）。补充待办的 Issue 用 title/brief/doneMeans。waiting 需要 note；done 需要满足 completionPolicy 的 result。核验型工单（verified-pull-request）默认由引擎自动验收；只有用户本轮明确要求人工收口时才可用 status=done 手工完成，request 必须逐字引用本轮用户完整原话，引擎会合并现有 PR 证据并在 result 标记 manualConfirmation=true、userInstruction=用户原话，不计为 CI 通过或已合并。取消用 bot_ticket_cancel。",
            json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "status": { "type": "string", "enum": ["todo", "running", "waiting", "done"] },
                    "note": { "type": "string", "description": "置为 waiting 时的等待说明" },
                    "question": { "type": "string", "description": "需要人回答的完整问题（可选）" },
                    "options": { "type": "array", "items": { "type": "string" }, "description": "可选答案" },
                    "kind": { "type": "string", "enum": ["input", "approval", "review", "unblock"], "description": "等待原因，默认 input" },
                    "title": { "type": "string" },
                    "brief": { "type": "string" },
                    "doneMeans": { "type": "string" },
                    "request": { "type": "string", "description": "可选：本轮用户原文引用，给了且本轮有用户原话时核对。核验型工单人工完成时必填，且必须逐字引用本轮用户完整原话" },
                    "result": {
                        "type": "object",
                        "description": "结果证据：随 done 一起写入，或单独回填。核验型工单人工完成时可省略，引擎会沿用现有 PR 证据并强制标记 manualConfirmation 与 userInstruction，ciPassed/merged 恒为 false",
                        "properties": {
                            "summary": { "type": "string", "description": "做了什么、是否有效" },
                            "changedFiles": { "type": "array", "items": { "type": "string" } },
                            "worktree": { "type": "string" },
                            "branch": { "type": "string" },
                            "commands": { "type": "array", "items": { "type": "string" } },
                            "checks": { "type": "array", "items": { "type": "string" } },
                            "artifacts": { "type": "array", "items": { "type": "string" } },
                            "commit": { "type": "string" },
                            "pullRequest": { "type": "string" },
                            "ciPassed": { "type": "boolean" },
                            "merged": { "type": "boolean" }
                        }
                    }
                },
                "required": ["ticketId"]
            }),
        ),
        spec(
            BOT_TICKET_LIST,
            "列出当前 Bot 的 Issue（可按状态过滤）。任务板信息不够时再用。",
            json!({
                "type": "object",
                "properties": { "status": { "type": "string" } }
            }),
        ),
        spec(
            BOT_TICKET_GET,
            "查看单个 Issue 的完整详情、证据与工人结果。",
            json!({
                "type": "object",
                "properties": { "ticketId": { "type": "string" } },
                "required": ["ticketId"]
            }),
        ),
        spec(
            BOT_TICKET_STEER,
            "给任意状态的 Issue 的 worker 追加要求（running、waiting、done、cancelled 都可以）：waiting 单不再被拦截，等待审核或已结束的 Issue 会恢复为 running 并重新监听 worker。text 是 Bot 写给 worker 的指令；有本轮用户原话时，request 必须逐字引用本轮用户原话，引擎核对后把用户原文作为引用附在同一条 Bot 消息里（不会把用户的短回复单独发进 worker 会话）。无用户原话的轮次（worker 回报、巡检）只发 text。",
            json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "text": { "type": "string", "description": "Bot 写给 worker 的下一步指令（不是用户原话；不要只复制用户的短回复）" },
                    "request": { "type": "string", "description": "本轮用户完整原话（有本轮用户原话时必填，逐字引用，引擎会核对；无用户原话的轮次可省略）" }
                },
                "required": ["ticketId", "text"]
            }),
        ),
        spec(
            BOT_TICKET_ANSWER,
            "回答 worker 提出的普通问题（审批与评审由本人处理）。answer 必须来自用户本轮明确回答。",
            json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "answer": { "type": "string" },
                    "request": { "type": "string", "description": "本轮用户完整原话" }
                },
                "required": ["ticketId", "answer", "request"]
            }),
        ),
        spec(
            BOT_TICKET_CANCEL,
            "取消一个 Issue。request 必须逐字引用本轮用户要求停止的完整原话，且目标唯一。",
            json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "request": { "type": "string", "description": "本轮用户完整原话" }
                },
                "required": ["ticketId", "request"]
            }),
        ),
        spec(
            BOT_PROJECT_LIST,
            "列出这个 Bot 可用的项目和 spaceId。",
            json!({ "type": "object", "properties": {} }),
        ),
        spec(
            BOT_MEMORY_REMEMBER,
            "记住用户明确要求长期记住的事实、偏好或项目规则。",
            json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "要记住的一句话事实" },
                    "topic": { "type": "string", "description": "可选的主题文件" },
                    "kind": {
                        "type": "string",
                        "enum": ["preference", "project-rule", "verification", "failure-pattern", "architecture", "workflow"],
                        "description": "记忆类型；用户偏好用 preference，项目规则用 project-rule"
                    },
                    "scope": { "type": "string", "description": "global、private 或 project:<项目别名>" },
                    "pinned": { "type": "boolean", "description": "置顶后每轮都会带在上下文里" }
                },
                "required": ["text"]
            }),
        ),
        spec(
            BOT_MEMORY_SEARCH,
            "按关键词查找长期记忆的完整条目。",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                },
                "required": ["query"]
            }),
        ),
        spec(
            BOT_MEMORY_FORGET,
            "忘掉用户明确要求删除的一条长期记忆。id 与 query 二选一（优先 id）；request 必须逐字引用本轮用户原话。",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "记忆 ID（如 mem_1a2b3c4d）" },
                    "query": { "type": "string", "description": "没有 ID 时用来定位唯一一条记忆的文本" },
                    "request": { "type": "string", "description": "本轮用户要求忘掉的完整原话，逐字复制" }
                },
                "required": ["request"]
            }),
        ),
        spec(
            BOT_HISTORY_SEARCH,
            "查找较早的对话片段或 Issue 结果，返回可回查的引用。",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" }
                },
                "required": ["query"]
            }),
        ),
        spec(
            BOT_HEARTBEAT_SUBMIT,
            "提交本轮心跳巡检的结构化结果。每次心跳调用一次；没有值得告诉用户的实质变化时传 silent=true。建议会去重并按上限截断，不能用来授权新建、取消或审批工单。",
            json!({
                "type": "object",
                "properties": {
                    "silent": { "type": "boolean", "description": "没有实质变化时传 true。" },
                    "summary": { "type": "string", "description": "给用户看的摘要；静默时留空。" },
                    "suggestions": {
                        "type": "array",
                        "description": "最多 3 条可执行建议。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "dedupeKey": { "type": "string" },
                                "ticketId": { "type": "string" },
                                "title": { "type": "string" },
                                "reason": { "type": "string" },
                                "action": {
                                    "type": "object",
                                    "properties": {
                                        "kind": { "type": "string", "enum": ["open_chat", "retry_ticket", "answer_need", "view_pr", "custom"] },
                                        "ticketId": { "type": "string" },
                                        "label": { "type": "string" },
                                        "payload": {}
                                    }
                                }
                            },
                            "required": ["title", "reason"]
                        }
                    }
                },
                "required": ["silent", "summary"]
            }),
        ),
        spec(
            BOT_SKILL_LIST,
            "列出 Bot 自己安装的 skill（Bot 文件夹 .agents/skills 与 .claude/skills 下的 SKILL.md），返回名称、说明、是否允许模型主动使用以及附带资源文件。只读。",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        spec(
            BOT_SKILL_READ,
            "读取 Bot 自己某个 skill 的完整说明正文（去掉 frontmatter）。仅当用户消息以 /<名称> 显式调用，或该 skill 允许模型主动使用时才读；设置了 disable-model-invocation 的 skill 只能在用户 /<名称> 调用时使用，不要去读它。",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "skill 名称（bot_skill_list 返回的 name）" }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        ),
        spec(
            BOT_SKILL_INSTALL,
            "把用户指定的 skill 安装到 Bot 自己的文件夹（.agents/skills/<名称>/ 为源，同时镜像到 .claude/skills/<名称>/），已有同名 skill 会被替换。只应在用户本轮明确要求安装某个 skill 时调用，request 必须逐字引用本轮用户原话。source 可以是 owner/repo、https://github.com/owner/repo[/tree/<ref>[/<子路径>]]、其他 git 地址或本机目录；仓库里有多个 skill 或 SKILL.md 在子目录（如 skills/<名称>）时用 skill 指定名称。",
            json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "skill 来源：owner/repo、GitHub 或 git 链接、本机目录" },
                    "skill": { "type": "string", "description": "要安装的 skill 名称（可选；仓库只有一个或来源本身就是 skill 目录时省略）" },
                    "rev": { "type": "string", "description": "分支、tag 或提交（可选）" },
                    "request": { "type": "string", "description": "本轮用户完整原话，逐字复制" }
                },
                "required": ["source", "request"],
                "additionalProperties": false
            }),
        ),
        spec(
            BOT_SCHEDULE_CREATE,
            "按用户要求创建一个周期性定时任务：到点由系统在独立会话里自动执行 prompt，完成后结果以「[定时任务回报]」提示回到主会话（不会启动模型新一轮，也不是用户消息）。用户明确要求「每天/每隔多久/到点帮我做某件事」时才用；一次性的耗时工作仍用 bot_task_start。request 必须逐字引用本轮用户原话。创建成功后告诉用户任务 id、周期和下次触发时间。",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "任务名称，一句话" },
                    "prompt": { "type": "string", "description": "每次到点要执行的内容，写给执行代理的完整说明（目标、范围、交付什么）" },
                    "everyMinutes": { "type": "integer", "minimum": 1, "maximum": 10080, "description": "固定间隔：每 N 分钟（1 分钟到 7 天）。与 time/runAt 三选一" },
                    "time": { "type": "string", "description": "每天/每周固定本地时间 HH:MM（24 小时制）。与 everyMinutes/runAt 三选一" },
                    "days": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 6 }, "description": "配合 time：0=周一 … 6=周日；省略表示每天" },
                    "runAt": { "type": "string", "description": "只运行一次的时间，RFC3339 带时区，例如 2027-01-02T09:00:00+08:00" },
                    "project": { "type": "string", "description": "可选：项目别名或 spaceId（见 bot_project_list / bot_board）；省略则在任务自己的目录里执行" },
                    "request": { "type": "string", "description": "本轮用户要求创建/修改定时任务的完整原话，逐字复制" }
                },
                "required": ["name", "prompt", "request"]
            }),
        ),
        spec(
            BOT_SCHEDULE_LIST,
            "列出这个 Bot 自己创建的定时任务：id、名称、启用状态、周期说明、下次触发时间、上次运行状态与摘要。只读，任何轮次都能看。",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        ),
        spec(
            BOT_SCHEDULE_UPDATE,
            "修改或停用/启用这个 Bot 自己创建的定时任务：name、prompt、everyMinutes/time/days/runAt、project、enabled 按需给。request 必须逐字引用本轮用户原话。停用传 enabled=false，重新启用传 enabled=true（下次触发从启用时刻重新计算）。",
            json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string", "description": "定时任务 id（st_…）" },
                    "name": { "type": "string" },
                    "prompt": { "type": "string" },
                    "everyMinutes": { "type": "integer", "minimum": 1, "maximum": 10080 },
                    "time": { "type": "string", "description": "本地 HH:MM" },
                    "days": { "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 6 } },
                    "runAt": { "type": "string", "description": "RFC3339" },
                    "project": { "type": "string", "description": "换绑项目（别名或 spaceId）；传空字符串表示不绑定项目" },
                    "enabled": { "type": "boolean", "description": "false 停用，true 启用" },
                    "request": { "type": "string", "description": "本轮用户原话，逐字复制" }
                },
                "required": ["taskId", "request"]
            }),
        ),
        spec(
            BOT_SCHEDULE_DELETE,
            "删除这个 Bot 自己创建的一个定时任务及其运行历史。request 必须逐字引用本轮用户要求删除的完整原话。",
            json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string" },
                    "request": { "type": "string", "description": "本轮用户完整原话，逐字复制" }
                },
                "required": ["taskId", "request"]
            }),
        ),
        spec(
            BOT_SCHEDULE_RUN,
            "立即试运行一次这个 Bot 自己的定时任务（不影响原定周期和下次触发时间）。request 必须逐字引用本轮用户要求立即运行的原话。",
            json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string" },
                    "request": { "type": "string", "description": "本轮用户完整原话，逐字复制" }
                },
                "required": ["taskId", "request"]
            }),
        ),
        spec(
            BOT_SCHEDULE_RUNS,
            "查看这个 Bot 自己的某个定时任务最近的运行记录（时间、触发方式、状态、结果摘要或失败原因）。只读。",
            json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                },
                "required": ["taskId"]
            }),
        ),
        spec(
            BOT_ASK_QUESTION,
            "向用户提问并把选项显示在会话的问题浮层里：一个问题 + 2~3 个互斥选项（可多选；用户也可以直接键入自己的回答）。只在确实需要用户拍板、且有明确互相排斥的选项时使用（例如合并/不合并、在几个实现方案里选一个、普通问答里让用户挑一项）；能直接回答、已有明确授权或只是汇报时不要为了走流程而提问。调用后工具会停在那里等待用户点选或键入；用户的回答会作为工具结果返回给你，同时就是用户本轮的明确输入——只按所选选项声明的动作继续，不能外推（例如选了「合并 PR」不等于授权发布）。绝不要自己替用户回答、把提问当成已批准，也不要在用户还没回答时重复提问。",
            json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "需要用户决定的问题，一句话说清；要授权动作时写清范围" },
                    "header": { "type": "string", "description": "可选短标题，例如「合并确认」" },
                    "options": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 3,
                        "items": { "type": "string", "description": "选项文字（也代表选它就声明的那件事，例如「合并 PR」）" }
                    },
                    "multiSelect": { "type": "boolean", "description": "是否可多选，默认 false（单选）" }
                },
                "required": ["question", "options"],
                "additionalProperties": false
            }),
        ),
    ]
}

/// 原话校验：`quote` 必须逐字出现在本轮用户原话里；短于 4 个字符时
/// 必须是整句，避免模型只摘一个词就授权派单。
pub fn verify_quote(user_text: &str, quote: &str) -> Result<(), String> {
    let quote = quote.trim();
    if quote.is_empty() {
        return Err("request 必须逐字引用本轮用户原话。".into());
    }
    if !user_text.contains(quote) {
        return Err(
            "request 必须逐字引用本轮用户原话。请复制完整原文，把你的理解写进 brief，无法确认时先询问用户。"
                .into(),
        );
    }
    if quote != user_text.trim() && quote.chars().count() < 4 {
        return Err(
            "request 必须逐字引用本轮用户原话。请复制完整原文，把你的理解写进 brief，无法确认时先询问用户。"
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_catalog_has_no_general_purpose_tools() {
        let names: Vec<String> = bot_tools().into_iter().map(|tool| tool.name).collect();
        assert!(names.iter().any(|name| name == BOT_TICKET_CREATE));
        assert!(names.iter().any(|name| name == BOT_MEMORY_SEARCH));
        for forbidden in ["bash", "shell", "write_file", "read_file", "subagent"] {
            assert!(!names.iter().any(|name| name == forbidden));
        }
    }

    #[test]
    fn quote_must_be_verbatim_and_long_enough() {
        let words = "请排查失败原因，不要删除测试";
        assert!(verify_quote(words, words).is_ok());
        assert!(verify_quote(words, "请排查失败原因，不要删除测试").is_ok());
        assert!(verify_quote(words, "排查").is_err());
        assert!(verify_quote(words, "不要删除测试").is_ok());
        assert!(verify_quote(words, "不要删除测试，然后提交").is_err());
        assert!(verify_quote(words, "").is_err());
    }
}
