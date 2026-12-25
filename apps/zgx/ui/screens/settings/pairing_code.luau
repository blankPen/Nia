-- The match code, said and taken: the six digits this device shows, and the
-- ones another device's shows (`docs/plans/2026-12-02-device-pairing.md`).
--
-- Two dialogs, both in the shape a code reads best in: a row of six boxes with
-- the digits in them. Six digits are a million guesses, which is small enough
-- to enumerate — what stops that is the relay, which keys the codes it stores
-- with a secret of its own that is not in its database, so a stolen database
-- holds no way to check a guess. The one you read out says the code and how
-- long it is good for; the one you type into takes the other device's code,
-- its field lying over the boxes, so the keys go where the digits are and the
-- boxes show what has been typed.
--
-- A code minted at the old width (eighteen digits) is still accepted until it
-- expires, so the boxes make room for it when one is typed.
--
--   code.show { open, code, left, on_copy }   the code to read out
--   code.join { open, value, busy, error, on_join }   the code to type in

local ds = require("@ds")
local locale = require("@ds/locale")

local M = {}

-- How many digits a match code has.
local DIGITS = 6
-- The width before the change: a code minted then is still accepted until it
-- expires, so the boxes make room for one when it is typed.
local LEGACY_DIGITS = 18
-- How many boxes a row shows (a code of six is one row).
local PER_ROW = 6
-- A box's size, and the room between them.
local W, H = 42, 54
-- (The room between a code's boxes: the theme's own spacing.)
local GAP = "$space.2"

-- Only figures, and only as many as a code can have.
local function clean(text: string): string
	return string.sub(string.gsub(text, "%D", ""), 1, LEGACY_DIGITS)
end

-- The digits of a code, each in its box, in rows of six: `digits` what is
-- there now, `at` which box the next digit goes in (nil: none is waiting).
--
-- A code of six is one row. The other two rows are there for an older,
-- longer code, and show only when one is being typed or read out.
local function boxes(digits: () -> string, at: (() -> number?)?): Node
	local rows: { [any]: any } = { gap = GAP, items = "center" }
	for start = 1, LEGACY_DIGITS, PER_ROW do
		local row: { [any]: any } = { gap = GAP, items = "center", justify = "center" }
		for i = start, math.min(start + PER_ROW - 1, LEGACY_DIGITS) do
			table.insert(row, ui.div {
				w = W,
				h = H,
				shrink = 0,
				items = "center",
				justify = "center",
				rounded = "$radius.lg",
				bg = if at then "$nia.field.control" else "$nia.secondary.bg",
				border = 1,
				-- (The box the next digit goes in says so, as it does in the
				-- input's own shape.)
				border_color = function(): string
					if at and at() == i then
						return "$accent"
					end
					return if at then "$nia.field.control_edge" else "$nia.group.edge"
				end,
				ui.text {
					function(): string
						return string.sub(digits(), i, i)
					end,
					font = "$font.mono",
					text_size = "$font.size.xl",
					line_height = "$font.line.xl",
					color = "$accent",
				},
			})
		end
		if start == 1 then
			table.insert(rows, ui.row(row))
		else
			-- (The row's own first box: a closure has to hold its own
			-- number, not the loop's.)
			local first = start
			table.insert(rows, ui.show(function(): boolean
				return #digits() > first - 1
			end, ui.row(row)))
		end
	end
	return ui.column(rows)
end

export type ShowProps = {
	open: State<boolean>,
	-- The code as it is (nil: none made yet).
	code: () -> string?,
	-- What's left of it ("9:42").
	left: () -> string,
	on_copy: () -> (),
}

-- The code to read out: six boxes with the digits in them, how long it is
-- good for, and where to type it.
function M.show(props: ShowProps): Node
	return ds.Dialog {
		open = props.open,
		title = ui.t("settings.pairing.code_title"),
		body = ui.t("settings.pairing.code_body"),
		size = "sm",
		cancel = ui.t("common.close"),
		ui.column {
			w_full = true,
			gap = "$space.3",
			items = "center",
			boxes(function(): string
				return props.code() or ""
			end, nil),
			ui.text {
				function(): string
					return props.left()
				end,
				font = "$font.mono",
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
			ui.text {
				ui.t("settings.pairing.code_hint"),
				w_full = true,
				align = "center",
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = "$text.secondary",
				wrap = true,
			},
			ds.Button {
				ui.t("settings.pairing.copy"),
				size = "sm",
				tone = "secondary",
				on_click = props.on_copy,
			},
		},
	}
end

export type JoinProps = {
	open: State<boolean>,
	-- The digits being typed.
	value: State<string>,
	-- While it is working, the field takes no key.
	busy: () -> boolean,
	-- What went wrong, in words ("" none).
	error: () -> string,
	on_join: () -> (),
}

-- The code to type in: six empty boxes, the field over them, and the way on.
function M.join(props: JoinProps): Node
	local value = props.value
	-- Only figures, and only six of them: what is typed is corrected as it
	-- is typed, so a pasted code with dashes in it is read as its digits.
	ui.effect(function()
		local raw = value:get()
		local only = clean(raw)
		if only ~= raw then
			value:set(only)
		end
	end)
	local function digits(): string
		return clean(value:get())
	end
	-- The box the next digit goes in (nil: the code is complete).
	local function at(): number?
		local n = #digits()
		local visible = DIGITS
		if n > DIGITS then
			visible = LEGACY_DIGITS
		end
		if n + 1 > visible then
			return nil
		end
		return n + 1
	end
	-- A code is complete at its width, or at the old one (a code minted
	-- before the width changed, typed here until it expires).
	local function ready(): boolean
		local n = #digits()
		return n == DIGITS or n == LEGACY_DIGITS
	end
	return ds.Dialog {
		open = props.open,
		title = ui.t("settings.pairing.join_title"),
		body = ui.t("settings.pairing.join_body"),
		size = "sm",
		confirm = {
			label = ui.t("settings.pairing.join_confirm"),
			on_click = props.on_join,
			-- (It stays open until the code is taken: a wrong one says so
			-- here, and the digits typed are still there.)
			keep_open = true,
			disabled = function(): boolean
				return props.busy() or not ready()
			end,
		},
		ui.column {
			w_full = true,
			gap = "$space.3",
			items = "center",
			ui.div {
				relative = true,
				w_full = true,
				items = "center",
				justify = "center",
				-- The boxes: what the digits look like.
				boxes(digits, at),
				-- The field over them: it takes the keys, and draws nothing
				-- itself (the boxes draw the digits).
				ui.div {
					absolute = true,
					left = 0,
					right = 0,
					top = 0,
					bottom = 0,
					ui.input {
						value = value,
						label = locale.s("settings.pairing.join_field"),
						inputmode = "numeric",
						bg = "#00000000",
						border = 0,
						color = "#00000000",
						caret_color = "#00000000",
						placeholder_color = "#00000000",
						focus = { border = 0, outline = 0 },
						disabled = props.busy,
						on_mount = function(el: Element)
							el:focus()
						end,
					},
				},
			},
			-- (Its line is kept whether or not there is a word for it: a
			-- wrong code saying so does not move the dialog's buttons.)
			ui.row {
				w_full = true,
				justify = "center",
				min_h = ui.raw(18, "the error line's height, held while there is none"),
				ui.text {
					function(): string
						return props.error()
					end,
					w_full = true,
					align = "center",
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = "$nia.tone.danger.ink",
					wrap = true,
				},
			},
		},
	}
end

return M
