-- Selecting text and doing something with it: the bar that floats by the
-- selection ("引用" / "标记"), the bubble that takes a mark's comment, and
-- the card a mark becomes in the conversation. One set of pieces for every
-- place that shows selectable text outside the transcript: the file
-- viewer/editor (ds/code_editor) and a terminal's output
-- (screens/panel/terminal).
--
--   SelectionMark.attach_quote(source, text)   quoted into the composer
--   SelectionMark.send(mark, chat)             sent as its own message
--   SelectionMark.Bar { top, left, on_quote, on_mark }
--   SelectionMark.Bubble { top, left, w, kind, label, text, value, on_submit, on_cancel }
--   SelectionMark.Card { mark }
--
-- A mark is a message of its own, read by the agent and drawn as a card
-- (`SelectionMark.parse` finds it in a user message, ds/user_message):
--
--   Marked passages:
--   - from: src/app.rs:12-14
--     kind: file
--     quoted:
--       let x = 1;
--       let y = 2;
--     comment:
--       这里为什么要这样写？
--
-- The card keeps its source (a file and line, or the terminal's id and
-- title) -- what the person was looking at when they wrote it.
--
-- (NIA-92 adds the same selection bar and card to the Bot main chat; it was
-- not merged on main when this was written, so these pieces live here, in
-- their own name space, to be shared once both land.)

local Icon = require("@self/icon")
local Button = require("@self/button")
local TextArea = require("@self/text_area")
local glass = require("@self/glass")
local material = require("@self/material")
local Quote = require("@self/quote")
local locale = require("@self/locale")

local M = {}

export type Source = {
	kind: "file" | "terminal",
	path: string?,
	line: number?,
	to: number?,
	terminal: string?,
	title: string?,
}

export type Mark = {
	kind: "file" | "terminal",
	label: string,
	text: string,
	comment: string,
}

-- The block's header (read by M.parse, and by the agent).
M.HEADER = "Marked passages:"

-- The comment being written for a mark (shared, so a fixture can fill it).
M.draft = ui.shared("ds.selection_mark.draft", "")

function M.reset_draft()
	M.draft:set("")
end

-- Where a selection is from, in words: `path:line` (or `path:line-to`)
-- for a file, `terminal:<id> · <title>` for a terminal.
function M.label(source: Source): string
	if source.kind == "terminal" then
		local id = source.terminal or ""
		local base = if id ~= "" then `terminal:{id}` else "terminal"
		if source.title and source.title ~= "" then
			return `{base} · {source.title}`
		end
		return base
	end
	local path = source.path or ""
	if source.line then
		if source.to and source.to ~= source.line then
			return `{path}:{source.line}-{source.to}`
		end
		return `{path}:{source.line}`
	end
	return path
end

function M.make(source: Source, text: string, comment: string): Mark
	return { kind = source.kind, label = M.label(source), text = text, comment = comment }
end

-- A quote of a selection (ds/quote): the same shape the transcript's
-- selection makes, so the composer's strip, the sent message's chips and
-- the prompt's `Selected from this conversation:` block carry it as they
-- are. The source is what it was quoted from.
function M.quote(source: Source, text: string): Quote.Quote
	return { text = text, who = M.label(source) }
end

-- `text` split on newlines, trailing blanks and trailing line breaks
-- dropped, indentation kept.
local function lines_of(text: string): { string }
	local s = string.gsub(text, "\r\n", "\n")
	s = string.gsub(s, "%s+$", "")
	if s == "" then
		return { "" }
	end
	local out: { string } = {}
	for line in string.gmatch(s .. "\n", "([^\n]*)\n") do
		table.insert(out, (string.gsub(line, "[ \t]+$", "")))
	end
	return out
end

-- The message a mark is sent as: the agent reads it, and M.parse finds it
-- again for the card.
function M.message(mark: Mark): string
	local out = { M.HEADER, `- from: {mark.label}`, `  kind: {mark.kind}`, "  quoted:" }
	for _, line in lines_of(mark.text) do
		table.insert(out, "    " .. line)
	end
	table.insert(out, "  comment:")
	for _, line in lines_of(mark.comment) do
		table.insert(out, "    " .. line)
	end
	return table.concat(out, "\n")
end

-- A message sent as a mark, read back: nil for every other message.
function M.parse(text: string): Mark?
	if type(text) ~= "string" or string.sub(text, 1, #M.HEADER + 1) ~= M.HEADER .. "\n" then
		return nil
	end
	local lines: { string } = {}
	for line in string.gmatch(text .. "\n", "([^\n]*)\n") do
		table.insert(lines, line)
	end
	local i = 2
	local from = lines[i]
	if not from or string.sub(from, 1, 8) ~= "- from: " then
		return nil
	end
	local label = string.sub(from, 9)
	i += 1
	local kind_line = lines[i]
	if not kind_line or string.sub(kind_line, 1, 8) ~= "  kind: " then
		return nil
	end
	local kind = string.sub(kind_line, 9)
	if kind ~= "file" and kind ~= "terminal" then
		return nil
	end
	i += 1
	if lines[i] ~= "  quoted:" then
		return nil
	end
	i += 1
	local quoted: { string } = {}
	while lines[i] and string.sub(lines[i], 1, 4) == "    " do
		table.insert(quoted, string.sub(lines[i], 5))
		i += 1
	end
	if lines[i] ~= "  comment:" then
		return nil
	end
	i += 1
	local comment: { string } = {}
	while lines[i] and string.sub(lines[i], 1, 4) == "    " do
		table.insert(comment, string.sub(lines[i], 5))
		i += 1
	end
	if lines[i] ~= nil then
		return nil
	end
	return {
		kind = kind,
		label = label,
		text = table.concat(quoted, "\n"),
		comment = table.concat(comment, "\n"),
	}
end

local function chat_shared(): any?
	local ok, shared = pcall(function(): any
		return (require :: any)("@app/screens/chat/shared")
	end)
	return if ok then shared else nil
end

local function chat_store(): any?
	local ok, store = pcall(function(): any
		return (require :: any)("@app/screens/chat/store")
	end)
	return if ok then store else nil
end

-- Quote a selection into the chat's composer (its chip there, its words in
-- the prompt). Whether there was a chat page to take it.
function M.attach_quote(source: Source, text: string): boolean
	local shared = chat_shared()
	if shared and type(shared.attach_quote) == "function" then
		shared.attach_quote(M.quote(source, text))
		return true
	end
	return false
end

local function toast_show_failed(why: string?)
	local ok, toast = pcall(function(): any
		return require("@self/toast")
	end)
	if ok and toast then
		toast.show { title = locale.s("ds.selection_mark.send_failed"), body = why, tone = "danger" }
	end
end
M.failed = toast_show_failed

-- Send a mark as its own message: to `chat` (when given and live), else to
-- the chat shown. While a turn runs the host queues it at the turn's end
-- (the way a typed message waits). Without a chat it goes into the
-- composer's draft, to send when there is one. "sent", "draft", or nil.
function M.send(mark: Mark, chat: string?): string?
	local shared = chat_shared()
	local store = chat_store()
	local text = M.message(mark)
	local sid = chat
	if (not sid or sid == "") and shared and type(shared.showing) == "function" then
		sid = shared.showing()
	end
	if sid and sid ~= "" and store and type(store.send) == "function" then
		local req: any = { session = sid, text = text, attachments = {} }
		local ok, p = pcall(store.send, req)
		if ok and p and type(p.after) == "function" then
			p:after(function() end, function(e: any)
				local why = if type(e) == "table" and e.message then tostring(e.message) else tostring(e)
				toast_show_failed(why)
				if type(store.insert) == "function" then
					store.insert(text)
				end
			end)
			return "sent"
		elseif ok then
			return "sent"
		end
	end
	if store and type(store.insert) == "function" then
		store.insert(text)
		return "draft"
	end
	return nil
end

-- The bar beside a selection: "引用" and "标记", in the transcript's
-- floating pill. `top`/`left` place it in the caller's `relative` box.
function M.Bar(props: {
	id: string?,
	top: number?,
	left: number?,
	right: number?,
	on_quote: (() -> ())?,
	on_mark: (() -> ())?,
}): Node
	local function word(id: string, text: Label, label: Label, act: (() -> ())?): Node
		return ui.button {
			id = id,
			label = label,
			h = 26,
			px = "$nia.space.snug",
			rounded = "$radius.full",
			bg = "#00000000",
			color = "$text.primary",
			text_size = "$font.size.sm",
			weight = "$font.weight.medium",
			cursor = "pointer",
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			on_click = act,
			text,
		}
	end
	local bar: { [any]: any } = {
		id = props.id or "selection-mark-bar",
		absolute = true,
		top = props.top or 0,
		left = props.left,
		right = props.right,
		gap = "$nia.space.hair",
		items = "center",
		shadow = "$shadow.md",
		selectable = false,
		word("selection-mark-quote", locale.t("ds.transcript.attach"), locale.t("ds.transcript.attach_hint"), props.on_quote),
		if props.on_mark
			then word("selection-mark-mark", locale.t("ds.selection_mark.mark"), locale.t("ds.selection_mark.mark_hint"), props.on_mark)
			else nil,
	}
	glass.style(bar, "menu")
	bar.rounded = "$radius.full"
	bar.p = "$nia.space.hair"
	return ui.row(bar)
end

-- The bubble a mark's comment is written in, beside the selection (the
-- transcript's mark bubble: the passage quoted on one line, a field, and
-- Cancel / Send).
function M.Bubble(props: {
	id: string?,
	top: number?,
	left: number?,
	w: number?,
	kind: "file" | "terminal",
	label: string,
	text: string,
	value: State<string>,
	placeholder: string?,
	on_submit: ((comment: string) -> ())?,
	on_cancel: (() -> ())?,
}): Node
	local value = props.value
	local function send()
		local comment = string.match(value:peek(), "^%s*(.-)%s*$") or ""
		if comment == "" then
			return
		end
		if props.on_submit then
			props.on_submit(comment)
		end
	end
	local p: { [any]: any } = {
		id = props.id or "selection-mark-bubble",
		absolute = true,
		top = props.top or 0,
		left = props.left or 0,
		w = props.w or 360,
		gap = "$space.2",
		p = "$space.3",
		selectable = false,
		pointer_events = "auto",
		role = "group",
		label = locale.t("ds.selection_mark.bubble_title"),
	}
	glass.style(p, "menu")
	p.rounded = "$radius.xl"
	p.max_w = 400
	p[#p + 1] = ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		Icon { name = "tag", size = 14, color = "$accent" },
		ui.text {
			locale.t("ds.selection_mark.title"),
			shrink = 0,
			text_size = "$font.size.sm",
			weight = "$font.weight.semibold",
			color = "$text.primary",
		},
		ui.row {
			min_w = 0,
			grow = 1,
			justify = "end",
			items = "center",
			gap = "$space.1",
			Icon { name = if props.kind == "terminal" then "terminal" else "document", size = 12, color = "$text.tertiary" },
			ui.text {
				props.label,
				literal = true,
				truncate = true,
				min_w = 0,
				font = "$font.mono",
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		},
	}
	p[#p + 1] = ui.row {
		w_full = true,
		gap = "$space.2",
		items = "stretch",
		ui.div {
			w = 2,
			shrink = 0,
			rounded = "$radius.full",
			bg = "$accent",
			opacity = ui.raw(0.55, "Nia's mark rule: the accent at 55%"),
		},
		ui.text {
			Quote.excerpt(props.text, 120),
			truncate = true,
			grow = 1,
			min_w = 0,
			text_size = "$font.size.sm",
			color = "$text.secondary",
		},
	}
	p[#p + 1] = TextArea {
		value = value,
		placeholder = props.placeholder or locale.t("ds.selection_mark.placeholder"),
		name = locale.t("ds.selection_mark.input_name"),
		rows = 2,
		max_rows = 6,
		w_full = true,
		autofocus = true,
		on_submit = function()
			send()
		end,
		on_key = function(e: any)
			if e.key == "Escape" then
				if props.on_cancel then
					props.on_cancel()
				end
				return true
			end
			return false
		end,
	}
	p[#p + 1] = ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		ui.text {
			locale.s("ds.selection_mark.send_hint", { key = ui.shortcut_text("cmd+enter") }),
			grow = 1,
			min_w = 0,
			truncate = true,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
		Button {
			locale.t("common.cancel"),
			tone = "ghost",
			size = "sm",
			on_click = function()
				if props.on_cancel then
					props.on_cancel()
				end
			end,
		},
		Button {
			locale.t("ds.selection_mark.submit"),
			size = "sm",
			disabled = function()
				return string.match(value:get(), "%S") == nil
			end,
			on_click = send,
		},
	}
	return ui.column(p)
end

-- The card a sent mark shows as in the conversation: what it is, where it
-- came from (the file and line, or the terminal), the passage quoted, and
-- the person's comment. The transcript's mark card's shape and inks, with
-- the source in place of "on Opus".
function M.Card(props: { mark: Mark }): Node
	local mk = props.mark
	return ui.column {
		role = "article",
		label = locale.s("ds.selection_mark.card_label", { source = mk.label, comment = mk.comment }),
		class = "selection-mark-card",
		w_full = true,
		gap = "$space.2",
		p = "$space.4",
		rounded = "$radius.xl",
		bg = material.pick("$nia.tone.accent.wash", "$nia.secondary.bg"),
		border = 1,
		border_color = "$nia.tone.accent.edge",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ui.div {
				w = 22,
				h = 22,
				shrink = 0,
				items = "center",
				justify = "center",
				rounded = "$radius.full",
				bg = "$accent",
				Icon { name = "tag", size = 13, color = "$accent.text" },
			},
			ui.text {
				locale.t("ds.selection_mark.title"),
				shrink = 0,
				text_size = "$font.size.sm",
				weight = "$font.weight.semibold",
				color = "$accent",
			},
			ui.row {
				min_w = 0,
				grow = 1,
				items = "center",
				gap = "$space.1",
				Icon {
					name = if mk.kind == "terminal" then "terminal" else "document",
					size = 12,
					color = "$text.tertiary",
				},
				ui.text {
					mk.label,
					literal = true,
					truncate = true,
					min_w = 0,
					font = "$font.mono",
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			},
		},
		ui.row {
			w_full = true,
			gap = "$space.2",
			items = "stretch",
			ui.div {
				w = 2,
				shrink = 0,
				rounded = "$radius.full",
				bg = "$accent",
				opacity = ui.raw(0.55, "Nia's mark rule: the accent at 55%"),
			},
			ui.text {
				mk.text,
				class = "selection-mark-card-quote",
				wrap = true,
				grow = 1,
				min_w = 0,
				text_size = "$font.size.md",
				line_height = 20,
				color = "$text.secondary",
			},
		},
		ui.text {
			mk.comment,
			class = "selection-mark-card-comment",
			wrap = true,
			text_size = "$font.size.md",
			line_height = 20,
			color = "$text.primary",
		},
	}
end

return M
