-- A mark's faces, one set for every place that shows selectable text (the
-- conversation's transcript, the file viewer/editor, a terminal's output):
-- the bar that floats by a selection ("Quote" / "Mark"), the bubble that
-- takes the comment, and the card a mark becomes in the conversation.
--
--   MarkCard.Bar { top, left, on_quote, on_mark }
--   MarkCard.Bubble { id, top, left, w, text, who, from, value, on_submit, on_cancel }
--   MarkCard.Bubble { id, kind = "file", label = "src/app.rs:12-14", text, value }
--   MarkCard.Hover { mark = { text = "…", comment = "…", who = "Opus", from = "…", msg = "a1" } }
--   MarkCard.Hover { mark = { kind = "file", who = "src/app.rs:12-14", text = "…", comment = "…" } }
--
-- A sent mark is a chip on its message, as a quote is (ds/user_message): the
-- passage's excerpt over its comment, its tag on the tile. Under the
-- pointer its hover card says what it is, where the passage is from (or
-- whose words it is on), the passage behind its rule, and the comment, all
-- of both so nothing reaches the agent unseen.

local Icon = require("@self/icon")
local Button = require("@self/button")
local TextArea = require("@self/text_area")
local HoverCard = require("@self/hover_card")
local glass = require("@self/glass")
local locale = require("@self/locale")
local Quote = require("@self/quote")

local M = {}

local CARD_W = 360

export type Mark = {
	text: string,
	comment: string,
	who: string?,
	from: string?,
	msg: string?,
	kind: "file" | "terminal"?,
}

-- Who a conversation mark is on: "on Opus · Sep 8, 1:43 PM".
function M.on(mk: Mark): string
	local who = if mk.who and mk.who ~= "" then mk.who else locale.s("ds.transcript.agent")
	if mk.from and mk.from ~= "" then
		return locale.s("ds.mark.on_who_at", { who = who, at = mk.from })
	end
	return locale.s("ds.mark.on_who", { who = who })
end

-- A mark's card under the pointer (its chip on the composer's strip or on a
-- sent message): what it is, where the passage is from (or whose words it
-- is on), the passage behind its rule, and the comment, all of both so
-- nothing reaches the agent unseen.
function M.Hover(mk: any): Node?
	if type(mk) ~= "table" then
		return nil
	end
	local source = mk.kind ~= nil and mk.kind ~= ""
	return HoverCard.Card {
		w = CARD_W,
		p = "$space.3",
		gap = "$space.2",
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.2",
			ui.div {
				w = 20,
				h = 20,
				shrink = 0,
				items = "center",
				justify = "center",
				rounded = "$radius.full",
				bg = "$accent",
				Icon { name = "tag", size = 12, color = "$accent.text" },
			},
			ui.text {
				locale.t("ds.mark.title"),
				shrink = 0,
				text_size = "$font.size.sm",
				weight = "$font.weight.semibold",
				color = "$accent",
			},
			if source
				then ui.row {
					grow = 1,
					min_w = 0,
					items = "center",
					justify = "end",
					gap = "$space.1",
					Icon { name = if mk.kind == "terminal" then "terminal" else "document", size = 12, color = "$text.tertiary" },
					ui.text {
						mk.who or "",
						literal = true,
						truncate = true,
						min_w = 0,
						font = "$font.mono",
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				}
				else ui.row {
					grow = 1,
					min_w = 0,
					items = "center",
					justify = "end",
					ui.text {
						M.on(mk),
						truncate = true,
						min_w = 0,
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
				mk.text or "",
				literal = true,
				wrap = true,
				grow = 1,
				min_w = 0,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.secondary",
			},
		},
		ui.text {
			mk.comment or "",
			literal = true,
			wrap = true,
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.primary",
		},
	}
end

-- The bubble that takes a mark's comment, floating by the selection.
-- `value` is the draft (a state); ⌘↵ or Send submits, Esc or Cancel folds
-- it away. `top`, `left`, `w` place it in the caller's box.
--
-- A conversation mark names who said the passage (`who`, `from`); a file
-- or terminal mark names its source (`kind`, `label`).
function M.Bubble(props: {
	id: string?,
	ref: Ref?,
	top: any?,
	left: any?,
	w: number?,
	text: string,
	who: string?,
	from: string?,
	kind: "file" | "terminal"?,
	label: string?,
	value: State<string>,
	placeholder: string?,
	send_id: string?,
	cancel_id: string?,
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
		id = props.id or "mark-bubble",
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
		if props.label
			then ui.row {
				min_w = 0,
				grow = 1,
				justify = "end",
				items = "center",
				gap = "$space.1",
				Icon {
					name = if props.kind == "terminal" then "terminal" else "document",
					size = 12,
					color = "$text.tertiary",
				},
				ui.text {
					props.label,
					literal = true,
					truncate = true,
					min_w = 0,
					font = "$font.mono",
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			}
			else ui.text {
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
		placeholder = props.placeholder or locale.t("ds.mark.placeholder"),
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
			id = props.cancel_id,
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
			id = props.send_id,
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

-- The bar beside a selection: "Quote" and "Mark", in the transcript's
-- floating pill. `top`/`left` place it in the caller's `relative` box.
function M.Bar(props: {
	id: string?,
	quote_id: string?,
	mark_id: string?,
	ref: Ref?,
	top: any?,
	left: any?,
	right: any?,
	quote_label: Label?,
	quote_hint: Label?,
	mark_label: Label?,
	mark_hint: Label?,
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
		ref = props.ref,
		absolute = true,
		top = props.top or 0,
		left = props.left,
		right = props.right,
		gap = "$nia.space.hair",
		items = "center",
		shadow = "$shadow.md",
		selectable = false,
		word(
			props.quote_id or "selection-mark-quote",
			props.quote_label or locale.t("ds.transcript.attach"),
			props.quote_hint or locale.t("ds.transcript.attach_hint"),
			props.on_quote
		),
		if props.on_mark
			then word(
				props.mark_id or "selection-mark-mark",
				props.mark_label or locale.t("ds.mark.mark"),
				props.mark_hint or locale.t("ds.mark.mark_hint"),
				props.on_mark
			)
			else nil,
	}
	if props.id then
		bar.id = props.id
	end
	glass.style(bar, "menu")
	bar.rounded = "$radius.full"
	bar.p = "$nia.space.hair"
	return ui.row(bar)
end

return M
