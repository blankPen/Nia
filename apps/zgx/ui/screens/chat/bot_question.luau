-- A Bot main chat's interactive question: the Bot asks the person to pick
-- among 2–3 options (one or several), or type their own answer.
--
-- The card is a projection of the chat document, not a state of its own:
-- the engine wrote the question as a `[提问]` notice in the conversation
-- (`crates/proto/src/bot.rs` AskQuestion), and chat/bot_messages derives its
-- answer from the person's next message in the same conversation. Clicking
-- an option sends the option's label as an ordinary user message, which is
-- the person's explicit answer (and what expires or closes the card).
--
-- A card opens active; once the person's next message lands it becomes
-- "selected" (that message matched an option, or `其他：…` when custom was
-- allowed) or "expired" (they typed something else, or the Bot asked a
-- newer question). Expired cards stay as a quiet record, never blocking the
-- conversation.

local ds = require("@ds")
local locale = require("@ds/locale")

local M = {}

local function trim(text: any): string
	if type(text) ~= "string" then
		return ""
	end
	return (string.gsub(text, "^%s*(.-)%s*$", "%1"))
end

-- What an option says under its label: why one would pick it, and what
-- picking it authorises (the engine's `effect`).
local function detail_of(o: any): string?
	local effect = trim(o.effect)
	local description = trim(o.description)
	if effect ~= "" and description ~= "" then
		return `{description} · {effect}`
	end
	if effect ~= "" then
		return effect
	end
	if description ~= "" then
		return description
	end
	return nil
end

local QuestionCard = ui.component(function(props: any): Node
	local m = props.message
	local q = m.question or {}
	local answer = m.answer or { status = "active" }
	local status = answer.status or "active"
	local active = status == "active"
	local multi = q.multiSelect == true
	local allow_custom = q.allowCustom == true
	local options = q.options or {}

	local initial_pick = ""
	local initial_checked: { [string]: boolean } = {}
	for _, id in answer.option_ids or {} do
		if not multi and initial_pick == "" then
			initial_pick = id
		end
		if multi then
			initial_checked[id] = true
		end
	end
	local picked = ui.use_state(initial_pick)
	local checked = ui.use_state(initial_checked)
	local custom = ui.use_state("")
	-- A card answers once: a second click (or Enter) before the message
	-- lands must not send a second answer.
	local sent = ui.use_state(false)

	local function answer_now(text: string)
		if sent:peek() or trim(text) == "" then
			return
		end
		sent:set(true)
		props.on_answer(text)
	end

	local function label_of(id: string): string?
		for _, o in options do
			if o.id == id then
				return o.label
			end
		end
		return nil
	end

	local function pick_single(id: string)
		if not active then
			return
		end
		picked:set(id)
		local label = label_of(id)
		if label then
			answer_now(label)
		end
	end

	local function picked_labels(): { string }
		local labels = {}
		local current = checked:get()
		for _, o in options do
			if current[o.id] == true then
				table.insert(labels, o.label)
			end
		end
		return labels
	end

	local function submit_multi()
		if not active or sent:peek() then
			return
		end
		local labels = picked_labels()
		local own = trim(custom:get())
		local parts: { string } = {}
		for _, label in labels do
			table.insert(parts, label)
		end
		if own ~= "" then
			table.insert(parts, `其他：{own}`)
		end
		if #parts == 0 then
			return
		end
		answer_now(table.concat(parts, "、"))
	end

	local function send_custom()
		if not active or sent:peek() then
			return
		end
		local own = trim(custom:get())
		if own == "" then
			return
		end
		answer_now(`其他：{own}`)
	end

	-- The options, as controls while active and as a quiet record after.
	local option_nodes: { Node } = {}
	if multi then
		for _, o in options do
			table.insert(
				option_nodes,
				ds.Checkbox {
					value = function(): boolean
						return checked:get()[o.id] == true
					end,
					label = o.label,
					description = detail_of(o),
					disabled = not active,
					on_change = function(on: boolean)
						if not active or sent:peek() then
							return
						end
						local next = table.clone(checked:get())
						next[o.id] = if on then true else nil
						checked:set(next)
					end,
				}
			)
		end
	else
		local radio_options = {}
		for _, o in options do
			table.insert(radio_options, {
				value = o.id,
				label = o.label,
				description = detail_of(o),
				disabled = not active,
			})
		end
		table.insert(
			option_nodes,
			ds.RadioGroup {
				value = picked,
				options = radio_options,
				label = q.question or "",
				disabled = not active,
				on_change = function(value: any)
					if active then
						pick_single(tostring(value))
					end
				end,
			}
		)
	end

	-- The person's own words, when the Bot allowed them.
	local custom_node: Node? = nil
	if allow_custom and active then
		custom_node = ui.row {
			w_full = true,
			gap = "$space.2",
			items = "center",
			ds.TextField {
				value = custom,
				placeholder = locale.s("chat.session.bot_question.custom_placeholder"),
				disabled = sent,
				w_full = true,
				on_commit = function(text: string)
					if multi then
						if trim(text) ~= "" then
							custom:set(text)
							submit_multi()
						end
					else
						local own = trim(text)
						if own ~= "" then
							answer_now(`其他：{own}`)
						end
					end
				end,
			},
			if not multi then
				ds.Button {
					ui.t("chat.session.bot_question.send"),
					tone = "secondary",
					size = "sm",
					disabled = function(): boolean
						return sent:get() or trim(custom:get()) == ""
					end,
					on_click = send_custom,
				}
			else
				nil,
		}
	end

	-- The footer: the way to submit a multi-select answer while active, or
	-- what the person chose / why the card closed once it is over.
	local footer: Node? = nil
	if active then
		if multi then
			footer = ui.row {
				w_full = true,
				items = "center",
				justify = "end",
				gap = "$space.2",
				ds.Button {
					ui.t("chat.session.bot_question.submit"),
					tone = "primary",
					size = "sm",
					disabled = function(): boolean
						return sent:get() or (#picked_labels() == 0 and trim(custom:get()) == "")
					end,
					on_click = submit_multi,
				},
			}
		end
	elseif status == "selected" then
		local chosen = ""
		if answer.custom and answer.custom ~= "" then
			chosen = locale.s("chat.session.bot_question.custom_answer", { text = answer.custom })
		else
			local labels = {}
			for _, id in answer.option_ids or {} do
				local label = label_of(id)
				if label then
					table.insert(labels, label)
				end
			end
			chosen = table.concat(labels, "、")
		end
		footer = ui.row {
			w_full = true,
			gap = "$space.1",
			items = "center",
			min_w = 0,
			ui.text {
				locale.s("chat.session.bot_question.selected_summary", { answer = chosen }),
				wrap = true,
				min_w = 0,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.secondary",
			},
		}
	elseif status == "expired" then
		local reason_key = if answer.reason == "superseded"
			then "chat.session.bot_question.expired_superseded"
			else "chat.session.bot_question.expired_typed"
		footer = ui.row {
			w_full = true,
			gap = "$space.1",
			items = "center",
			min_w = 0,
			ui.text {
				locale.s(reason_key),
				wrap = true,
				min_w = 0,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.tertiary",
			},
		}
	end

	local badge = if status == "selected"
		then ds.Badge { ui.t("chat.session.bot_question.selected"), tone = "success", size = "sm" }
		elseif status == "expired"
			then ds.Badge { ui.t("chat.session.bot_question.expired"), tone = "neutral", size = "sm" }
			else ds.Badge { ui.t("chat.session.bot_question.pending"), tone = "info", size = "sm" }

	local hint_key = if multi then "chat.session.bot_question.choose_many" else "chat.session.bot_question.choose_one"

	return ui.column {
		hook = "chat.message.question",
		class = "message message-question",
		provide = { message = m.source_id or m.id },
		w_full = true,
		gap = "$space.2",
		px = "$space.3",
		py = "$space.3",
		rounded = "$radius.lg",
		bg = "$surface.raised",
		border = 1,
		border_color = "$border.subtle",
		selectable = false,
		-- The head: what it is (a question, already answered, closed) and,
		-- while it waits, how answering works.
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			min_w = 0,
			badge,
			if type(q.header) == "string" and q.header ~= ""
				then ui.text {
					q.header,
					literal = true,
					text_size = "$font.size.xs",
					line_height = "$font.line.xs",
					weight = "$font.weight.medium",
					letter_spacing = 0.6,
					color = "$text.tertiary",
				}
				else nil,
			ui.div { grow = 1 },
			if active
				then ui.text {
					locale.s(hint_key),
					text_size = "$font.size.xs",
					line_height = "$font.line.xs",
					color = "$text.tertiary",
				}
				else nil,
		},
		ui.text {
			q.question or "",
			literal = true,
			wrap = true,
			w_full = true,
			text_size = "$font.size.md",
			line_height = "$font.line.md",
			weight = "$font.weight.medium",
			color = "$text.primary",
		},
		ui.column {
			w_full = true,
			gap = "$space.2",
			table.unpack(option_nodes),
		},
		if custom_node then custom_node else nil,
		if footer then footer else nil,
	}
end)

-- The row the transcript draws for a question notice: `message` is the
-- derived row from chat/bot_messages (`question` and `answer`), `on_answer`
-- sends the person's answer as their next message.
function M.row(message: any, on_answer: (string) -> ()): Node
	return QuestionCard { message = message, on_answer = on_answer }
end

return M
