-- A small, non-interactive sample for the smart picker. Only this subtree
-- wears the draft. The controls remain legible, even with preview paused.
local M = {}

local function label(key: string, ink: string): Node
	return ui.text { ui.t(`themes.editor.role.{key}`), color = ink, text_size = "$font.size.sm", truncate = true }
end

local function interface(): Node
	local pane = ui.row {
		w_full = true, p = "$space.2", items = "center", gap = "$space.2", bg = "$nia.pane.solid", rounded = "$radius.lg",
		outline = 1, outline_offset = -1, outline_color = "$nia.inset.edge",
		ui.row {
			grow = 1, basis = 0, min_w = 0, p = "$space.2", h = 44, items = "center", gap = "$space.2",
			bg = "$nia.group.solid", rounded = "$radius.lg", border = 1, border_color = "$nia.group.edge",
			label("text", "$text.primary"), label("muted", "$text.secondary"),
			ui.div { grow = 1 },
			ui.div { w = 9, h = 9, rounded = "$radius.full", bg = "$success" },
			ui.div { w = 9, h = 9, rounded = "$radius.full", bg = "$warning" },
			ui.div { w = 9, h = 9, rounded = "$radius.full", bg = "$danger" },
		},
		ui.row {
			grow = 1.4, basis = 0, min_w = 0, p = "$space.2", h = 44, items = "center", gap = "$space.2",
			bg = "$nia.dialog.solid", rounded = "$radius.lg", border = 1, border_color = "$border.subtle",
			label("popup", "$text.primary"),
			ui.div {
				grow = 1, h = 26, justify = "center", px = "$space.2", rounded = "$radius.md",
				bg = "$nia.field.bg", border = 1, border_color = "$nia.field.edge",
				label("field", "$nia.field.placeholder"),
			},
			ui.div {
				h = 26, justify = "center", px = "$space.2", rounded = "$radius.md", bg = "$accent",
				label("accent", "$accent.text"),
			},
		},
	}
	return ui.div { w_full = true, p = "$nia.space.tight", bg = "$nia.window", pane }
end

local function code(): Node
	local function span(text: string, ink: string): Node
		return ui.text { text, literal = true, color = ink, font = "$font.mono", text_size = "$font.size.sm" }
	end
	return ui.row {
		w_full = true, h = 60, px = "$space.3", items = "center", bg = "$nia.group.solid",
		span("local ", "$nia.syntax.keyword"), span("title ", "$nia.syntax.variable"),
		span("= ", "$nia.syntax.operator"), span("format", "$nia.syntax.function"),
		span("(", "$nia.syntax.punctuation"), span('"Nia"', "$nia.syntax.string"),
		span(", ", "$nia.syntax.punctuation"), span("3", "$nia.syntax.number"),
		span(")  ", "$nia.syntax.punctuation"), span("-- preview", "$nia.syntax.comment"),
	}
end

local function terminal(): Node
	local chips = {}
	for n = 0, 15 do
		table.insert(chips, ui.div { grow = 1, h = 17, rounded = "$radius.sm", bg = `$terminal.ansi.{n}` })
	end
	return ui.row {
		w_full = true, h = 60, px = "$space.3", items = "center", gap = "$space.2", bg = "$terminal.background",
		ui.text { "$ nia", literal = true, color = "$terminal.foreground", font = "$font.mono" },
		ui.row { grow = 1, gap = "$space.1", table.unpack(chips) },
	}
end

function M.view(kind: State<string>, scene: State<string>): Node
	return ui.div {
		theme = function() return `editor-sample-{kind:get()}` end,
		w_full = true, rounded = "$radius.lg", overflow = "hidden", border = 1, border_color = "$border",
		aria_hidden = true, pointer_events = "none",
		ui.presence(function() return scene:get() end, function(scope: string)
			if scope == "code" then return code() end
			if scope == "terminal" then return terminal() end
			return interface()
		end, { w_full = true }),
	}
end

return M
