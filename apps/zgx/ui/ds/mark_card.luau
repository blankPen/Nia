-- A mark's two faces: the card it becomes in the conversation (the passage
-- quoted, over the comment the person wrote about it, with a way back to
-- the passage), and the bubble that takes the comment beside the selection.
--
--   MarkCard { mark = { text = "…", comment = "…", who = "Opus", from = "…", msg = "a1" } }
--   MarkBubble { text = "…", who = "Opus", from = "…", value = draft, on_submit = …, on_cancel = … }
--
-- The card is deliberately none of the transcript's other shapes: not the
-- person's bubble at the right (ds/user_message), not the reply's prose on
-- the page, not the quiet ticket marker. It wears the accent's wash and
-- edge, a tag, the quoted passage set behind a rule, and the comment in the
-- page's own ink.

local Icon = require("@self/icon")
local Button = require("@self/button")
local TextArea = require("@self/text_area")
local glass = require("@self/glass")
local material = require("@self/material")
local locale = require("@self/locale")
local Quote = require("@self/quote")

local M = {}

export type Mark = { text: string, comment: string, who: string?, from: string?, msg: string? }

-- Who a mark is on: "on Opus · Sep 8, 1:43 PM".
function M.on(mk: Mark): string
	local who = if mk.who and mk.who ~= "" then mk.who else locale.s("ds.transcript.agent")
	if mk.from and mk.from ~= "" then
		return locale.s("ds.mark.on_who_at", { who = who, at = mk.from })
	end
	return locale.s("ds.mark.on_who", { who = who })
end

-- The card a sent mark shows as. (`waiting`: "sending", "failed", or
-- nothing once it is in the conversation; a function of its row's state.)
M.Card = ui.component(function(props: { mark: Mark, waiting: (string | (() -> string?))?, on_locate: ((Mark) -> ())? }): Node
	local mk = props.mark
	local locate = props.on_locate
	local given = props.waiting
	local waiting: string? = if type(given) == "function" then given() else given
	return ui.column {
		role = "article",
		label = locale.s("ds.mark.card_label", { who = mk.who or "", comment = mk.comment }),
		class = "mark-card",
		w_full = true,
		gap = "$space.2",
		p = "$space.4",
		rounded = "$radius.xl",
		bg = material.pick("$nia.tone.accent.wash", "$nia.secondary.bg"),
		border = 1,
		border_color = "$nia.tone.accent.edge",
		-- Its head: what it is, whose words it is on (and when), and the
		-- way back to them.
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
				locale.t("ds.mark.title"),
				shrink = 0,
				text_size = "$font.size.sm",
				weight = "$font.weight.semibold",
				color = "$accent",
			},
			ui.text {
				M.on(mk),
				truncate = true,
				min_w = 0,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
			ui.div { grow = 1 },
			if locate
				then Button {
					id = "mark-locate",
					locale.t("ds.mark.locate"),
					tone = "ghost",
					size = "xs",
					tooltip = locale.s("ds.mark.locate_hint"),
					on_click = function()
						locate(mk)
					end,
					Icon { name = "map-arrow-right", size = 13 },
				}
				else nil,
		},
		-- The passage it is about.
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
				class = "mark-card-quote",
				wrap = true,
				grow = 1,
				min_w = 0,
				text_size = "$font.size.md",
				line_height = 20,
				color = "$text.secondary",
			},
		},
		-- What the person said about it.
		ui.text {
			mk.comment,
			class = "mark-card-comment",
			wrap = true,
			text_size = "$font.size.md",
			line_height = 20,
			color = "$text.primary",
		},
		if waiting == "sending"
			then ui.text { locale.t("ds.mark.sending"), text_size = "$font.size.xs", color = "$text.tertiary" }
			elseif waiting == "failed" then ui.text { locale.t("ds.mark.failed"), text_size = "$font.size.xs", color = "$danger" }
			else nil,
	}
end)

-- The bubble that takes a mark's comment, floating by the selection.
-- `value` is the draft (a state); ⌘↵ or Send submits, Esc or Cancel folds
-- it away. `top`, `left`, `w` place it (the transcript's, as its overlay).
function M.Bubble(props: {
	ref: Ref?,
	top: (() -> number)?,
	left: (() -> number)?,
	w: number?,
	text: string,
	who: string?,
	from: string?,
	value: State<string>,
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
	local on = M.on({ text = props.text, comment = "", who = props.who, from = props.from })
	local p: { [any]: any } = {
		id = "mark-bubble",
		ref = props.ref,
		absolute = true,
		top = props.top or 0,
		left = props.left or 0,
		w = props.w or 360,
		gap = "$space.2",
		p = "$space.3",
		selectable = false,
		pointer_events = "auto",
		role = "group",
		label = locale.t("ds.mark.bubble_title"),
	}
	glass.style(p, "menu")
	p.rounded = "$radius.xl"
	p.max_w = 400
	-- Its head.
	p[#p + 1] = ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		Icon { name = "tag", size = 14, color = "$accent" },
		ui.text {
			locale.t("ds.mark.title"),
			shrink = 0,
			text_size = "$font.size.sm",
			weight = "$font.weight.semibold",
			color = "$text.primary",
		},
		ui.text {
			on,
			truncate = true,
			min_w = 0,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
	}
	-- The passage being marked, one line.
	p[#p + 1] = ui.row {
		w_full = true,
		gap = "$space.2",
		items = "stretch",
		ui.div { w = 2, shrink = 0, rounded = "$radius.full", bg = "$accent", opacity = ui.raw(0.55, "Nia's mark rule: the accent at 55%") },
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
		placeholder = locale.t("ds.mark.placeholder"),
		name = locale.t("ds.mark.input_name"),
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
	-- Cancel, a hint, Send.
	p[#p + 1] = ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		ui.text {
			locale.s("ds.mark.send_hint", { key = ui.shortcut_text("cmd+enter") }),
			grow = 1,
			min_w = 0,
			truncate = true,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
		Button {
			id = "mark-cancel",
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
			id = "mark-send",
			locale.t("ds.mark.submit"),
			size = "sm",
			disabled = function()
				return string.match(value:get(), "%S") == nil
			end,
			on_click = send,
		},
	}
	return ui.column(p)
end

return M
