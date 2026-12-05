-- The composer's context controls, as T3Code draws them: the workspace
-- chip and its menu, the access mode's chip and its panel, the branch chip
-- and its list.
--
-- (T3Code's measures are its own, and these copy them. A small control (the
-- composer's strip uses these alone): 24 high, 7 of inset at its sides, an
-- 8-point corner, a 6-point gap between its glyph and its words, its words
-- at 12, its glyph at 12, in a regular weight. A radio row: 28 high, 8 of
-- inset, a bare glyph at 12, a 6-point gap, a name at 14, and the chosen row
-- filled, not checked. A combobox row: a tile at 16, a name at 14.)

local Dropdown = require("@self/dropdown")
local Icon = require("@self/icon")
local Menu = require("@self/menu")
local locale = require("@self/locale")

local M = {}

-- A list, however it was given (a list, a state or a function of one).
local function list_of(given: any): { Dropdown.Item }
	if type(given) == "function" then
		local call: () -> { Dropdown.Item } = given
		return call()
	elseif type(given) == "userdata" then
		local state: State<{ Dropdown.Item }> = given
		return state:get()
	end
	return given or {}
end

-- T3Code's controls, in its measures: a small one (the composer's strip
-- uses these alone) is 24 high, 7 of inset at its sides, an 8-point corner,
-- a 6-point gap between its glyph and its words, its words at 12, its glyph
-- at 12, in a regular weight.
local SMALL = { h = 24, px = 7, words = 12, glyph = 12, weight = "regular" }
-- A control: a chip that opens its panel. Its words brighten under the
-- pointer, as T3Code's do, and it washes while its panel is open, as a chip
-- is. Its glyph and its words are read as they are drawn, so a chip that
-- says another thing (another mode, another ref) says it.
--
-- (The gap between the glyph and the words is the row's, not the button's:
-- a chip with no words (short of room) is its glyph alone, with no gap
-- left over.)
local function control(
	menu: { open: State<boolean>, toggle: () -> () },
	c: { h: number, px: number, words: number, glyph: number, weight: string },
	label: string,
	icon: () -> Icon.Name,
	words: () -> string?
): Node
	return ui.button {
		label = label,
		h = c.h,
		px = ui.raw(c.px, "a control's inset at its sides"),
		items = "center",
		rounded = ui.raw(8, "a control's corner"),
		text_size = ui.raw(c.words, "a control's words"),
		weight = "$font.weight." .. c.weight,
		color = "$text.secondary",
		bg = function(): string
			return if menu.open:get() then "$hover" else "#00000000"
		end,
		hover = { bg = "$hover", color = "$text.primary" },
		active = { bg = "$pressed", color = "$text.primary" },
		on_click = menu.toggle,
		ui.row {
			items = "center",
			gap = ui.raw(6, "the gap between a control's glyph and its words"),
			ui.div {
				shrink = 0,
				Icon { name = icon, size = c.glyph },
			},
			ui.show(function(): boolean
				local w = words()
				return w ~= nil and w ~= ""
			end, ui.text {
				function(): string
					return words() or ""
				end,
				text_size = ui.raw(c.words, "a control's words"),
				color = "$text.secondary",
				shrink = 0,
			}),
		},
	}
end

-- The workspace: where the chat works — the project's own checkout, or a
-- worktree of its own. A chip naming it, opening a menu of the two under
-- a title, as T3Code's does.
--
-- The menu's rows say the two and nothing more (T3Code's say only the
-- name): what each is for, the "Work in" panel says.
function M.Workspace(props: {
	value: State<string?>,
	-- (The chip's words gone: short of room, the chip is its glyph alone.)
	folded: () -> boolean,
	-- (Where the panel opens: the side the composer's is on.)
	side: () -> string,
}): Node
	local function worktree(): boolean
		return props.value:get() == "worktree"
	end
	return Dropdown {
		value = props.value,
		items = {
			{ value = "local", label = locale.s("ds.composer.checkout.mode_local"), icon = "folder" },
			{ value = "worktree", label = locale.s("ds.composer.checkout.mode_worktree"), icon = "worktree" },
		},
		row_style = "radio",
		heading = locale.t("ds.composer.checkout.heading"),
		-- (No search: two modes to pick from, as T3Code's menu has none.)
		search = false,
		width = 200,
		placement = { side = props.side(), align = "start", offset = 6 },
		trigger = function(menu: Dropdown.Menu): Node
			return control(
				menu,
				SMALL,
				locale.s("ds.composer.checkout.heading"),
				function(): Icon.Name
					return if worktree() then "worktree" else "folder"
				end,
				function(): string?
					if props.folded() then
						return nil
					end
					return locale.s(
						if worktree() then "ds.composer.checkout.mode_worktree" else "ds.composer.checkout.mode_local"
					)
				end
			)
		end,
	}
end

-- The access mode: what the agent may do unasked. A chip naming the mode,
-- opening a panel that shows the modes as a track of glyphs, with the one
-- under the pointer named under it, as T3Code's does.
function M.Permissions(props: {
	value: State<string?>,
	-- (Whether the agent has Auto at all: it is offered where it has one,
	-- or while it is the mode chosen.)
	auto: () -> boolean,
	-- (Where the panel opens: the side the composer's is on.)
	side: () -> string,
	-- (Told of a pick.)
	on_choose: ((v: string) -> ())?,
	-- (Plan mode's own row, under a rule: Nia's own, beside T3Code's modes.)
	extra: Node?,
	-- (Whether plan mode is on: the chip's glyph takes the accent, and it
	-- says so after the mode's name, as it did before.)
	plan: (() -> boolean)?,
	-- (The chip's words gone: short of room, the chip is its glyph alone.)
	folded: (() -> boolean)?,
}): Node
	-- The modes, as Nia offers them; their icons (Central Icons,
	-- centralicons.com, round outlined, radius 2, stroke 1.5) say what each
	-- does: it waits for you (a raised hand), edits go through (a pencil
	-- with sparkles), the agent's reviewer vets each action (a shield),
	-- nothing is held back (an open padlock).
	local function modes(): { Dropdown.Item }
		local out: { Dropdown.Item } = {
			{
				value = "supervised",
				icon = "access-supervised",
				label = locale.s("ds.composer.access.supervised"),
				description = locale.s("ds.composer.access.supervised_hint"),
			},
			{
				value = "edits",
				icon = "access-edits",
				label = locale.s("ds.composer.access.edits"),
				description = locale.s("ds.composer.access.edits_hint"),
			},
		}
		local auto = props.auto()
		if auto or props.value:get() == "auto" then
			table.insert(out, {
				value = "auto",
				icon = "shield-check",
				label = locale.s(if auto then "ds.composer.access.auto" else "ds.composer.access.auto_unavailable"),
				description = locale.s(
					if auto then "ds.composer.access.auto_hint" else "ds.composer.access.auto_unavailable_hint"
				),
				disabled = not auto,
			})
		end
		table.insert(out, {
			value = "full",
			icon = "access-full",
			label = locale.s("ds.composer.access.full"),
			description = locale.s("ds.composer.access.full_hint"),
		})
		return out
	end
	-- The mode chosen (read where it is shown, so it follows the pick).
	local function chosen(): string
		return props.value:get() or "supervised"
	end
	-- The mode shown under the track: the one the pointer rests on, else the
	-- one chosen.
	local preview = ui.use_state(nil :: string?)
	local function shown(): Dropdown.Item
		local v = preview:get() or chosen()
		for _, item in modes() do
			if item.value == v then
				return item
			end
		end
		return modes()[1]
	end
	local open = ui.use_state(false)
	-- A mode picked: the mode takes it, the panel closes, and the app is told.
	local function pick(v: string)
		preview:set(nil)
		props.value:set(v)
		if props.on_choose then
			props.on_choose(v)
		end
		open:set(false)
	end
	-- The track: the modes as a row of glyphs, each a quarter of it.
	local function segments(list: { Dropdown.Item }): { Node }
		local out: { Node } = {}
		for i, item in list do
			table.insert(out, ui.button {
				grow = 1,
				h = 24,
				items = "center",
				justify = "center",
				-- (The first and last segments round the track's own outer
				-- corners; the rest are square, as T3Code's are.)
				rounded = 0,
				rounded_tl = (if i == 1 then ui.raw(6, "a segment's outer corner") else nil),
				rounded_bl = (if i == 1 then ui.raw(6, "a segment's outer corner") else nil),
				rounded_tr = (if i == #list then ui.raw(6, "a segment's outer corner") else nil),
				rounded_br = (if i == #list then ui.raw(6, "a segment's outer corner") else nil),
				bg = function(): string
					return if item.value == chosen() then "$nia.menu.selected" else "#00000000"
				end,
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				color = "$text.secondary",
				label = item.label,
				on_hover = function(inside: boolean)
					if inside then
						preview:set(item.value)
					end
				end,
				on_click = function()
					pick(item.value)
				end,
				Icon { name = item.icon :: Icon.Name, size = 14 },
			})
		end
		return out
	end
	-- The panel's body: the modes as a track of glyphs (each a quarter of
	-- it), and under it the mode named, with what it means.
	local function body(): Node
		local list = modes()
		return ui.column {
			w_full = true,
			px = ui.raw(8, "the panel's inset at its sides"),
			py = ui.raw(6, "the panel's inset above and below"),
			gap = ui.raw(6, "the gap between the panel's parts"),
			ui.text {
				locale.t("ds.composer.access.heading"),
				text_size = ui.raw(12, "the panel's title"),
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
			ui.row {
				w_full = true,
				gap = 0,
				rounded = ui.raw(8, "the track's corner"),
				-- (The track's own fill: a white wash, as T3Code's track has.)
				bg = "#ffffff0b",
				p = ui.raw(2, "the track's inset"),
				table.unpack(segments(list)),
			},
			ui.column {
				w_full = true,
				gap = ui.raw(2, "the gap between the mode's name and what it means"),
				ui.text {
					function(): string
						return shown().label
					end,
					text_size = ui.raw(14, "the mode's name"),
					-- (A mode only previewed is named quietly; the chosen one
					-- in the foreground, as T3Code's names it.)
					color = function(): string
						return if shown().value == chosen() then "$text.primary" else "$text.secondary"
					end,
				},
				ui.div {
					w_full = true,
					-- (Two lines' room, whether the mode says one or two: the
					-- panel does not change its height as the pointer moves.)
					min_h = 32,
					ui.text {
						function(): string
							return shown().description or ""
						end,
						text_size = ui.raw(12, "what the mode means"),
						line_height = ui.raw(16, "a line of what the mode means"),
						color = "$text.secondary",
						wrap = true,
					},
				},
			},
			(if props.extra
				then ui.column {
					w_full = true,
					Menu.Rule(),
					props.extra,
				}
				else nil),
		}
	end
	-- The chip: the mode's glyph and its name, as the strip's other
	-- controls are (a small one: 24 high, 12 for its words and its glyph).
	-- Short of room, it is its glyph alone; with plan mode on, the glyph
	-- takes the accent and the chip says so after the mode's name.
	--
	-- (Its glyph and its words are read as they are drawn: the mode changes,
	-- the chip says the other one.)
	local function folded(): boolean
		return if props.folded then props.folded() else false
	end
	local function planned(): boolean
		return if props.plan then props.plan() else false
	end
	local function mode_label(): string
		for _, item in modes() do
			if item.value == chosen() then
				return item.label
			end
		end
		return modes()[1].label
	end
	local function mode_icon(): Icon.Name
		for _, item in modes() do
			if item.value == chosen() then
				return item.icon
			end
		end
		return modes()[1].icon
	end
	local chip = ui.button {
		label = locale.s("ds.composer.access.label"),
		h = SMALL.h,
		px = ui.raw(SMALL.px, "a control's inset at its sides"),
		items = "center",
		rounded = ui.raw(8, "a control's corner"),
		text_size = ui.raw(SMALL.words, "a control's words"),
		weight = "$font.weight." .. SMALL.weight,
		color = "$text.secondary",
		bg = function(): string
			return if open:get() then "$hover" else "#00000000"
		end,
		hover = { bg = "$hover", color = "$text.primary" },
		active = { bg = "$pressed", color = "$text.primary" },
		on_click = function()
			preview:set(nil)
			open:toggle()
		end,
		ui.row {
			items = "center",
			gap = ui.raw(6, "the gap between a control's glyph and its words"),
			-- (The glyph takes the accent while plan mode is on; otherwise it
			-- is the chip's own ink, and brightens with it.)
			ui.presence(planned, function(on: boolean): Node
				return ui.div {
					shrink = 0,
					color = if on then "$accent.text" else nil,
					Icon { name = mode_icon, size = SMALL.glyph },
				}
			end),
			ui.show(function(): boolean
				return not folded()
			end, ui.text {
				mode_label,
				text_size = ui.raw(SMALL.words, "a control's words"),
				color = "$text.secondary",
				shrink = 0,
			}),
			ui.show(function(): boolean
				return not folded() and planned()
			end, ui.text {
				locale.s("ds.composer.plan.short"),
				text_size = ui.raw(SMALL.words, "a control's words"),
				color = "$text.tertiary",
				shrink = 0,
			}),
		},
	}
	return ui.popover(Menu.panel {
		class = "composer-permissions-panel",
		open = open,
		anchor = chip,
		label = locale.s("ds.composer.access.heading"),
		-- (Above the chip, from its end, as T3Code's panel opens.)
		placement = { side = props.side(), align = "end", offset = 6 },
		w = 288,
		build = body,
	})
end

-- The branch: the ref a new chat runs on. A chip with the ref's glyph and
-- its name, opening the project's refs to pick from, as T3Code's does.
function M.Branch(props: {
	value: State<string?>,
	items: { Dropdown.Item } | State<{ Dropdown.Item }> | () -> { Dropdown.Item },
	-- (What the chip says instead, while it says anything.)
	say: (() -> string?)?,
	-- (What the list says when it has nothing.)
	empty: ((query: string) -> Dropdown.Empty)?,
	-- (The search field's placeholder.)
	search: string,
	-- (Which rows show at all: a list with no project shows none.)
	list_when: (() -> boolean)?,
	-- (The chip's words gone: short of room, the chip is its glyph alone.)
	folded: () -> boolean,
	-- (Where the panel opens: the side the composer's is on.)
	side: () -> string,
}): Node
	return Dropdown {
		value = props.value,
		items = props.items,
		say = props.say,
		empty = props.empty,
		search = props.search,
		list_when = props.list_when,
		row_style = "plain",
		width = 320,
		placement = { side = props.side(), align = "end", offset = 6 },
		trigger = function(menu: Dropdown.Menu): Node
			local function named(): string
				if props.say then
					local said = props.say()
					if said and said ~= "" then
						return said
					end
				end
				local v = props.value:get()
				for _, item in list_of(props.items) do
					if item.value == v then
						return item.label
					end
				end
				return locale.s("ds.composer.branch.no_ref")
			end
			return control(
				menu,
				SMALL,
				locale.s("ds.composer.branch.label"),
				function(): Icon.Name
					return "git-branch"
				end,
				function(): string?
					if props.folded() then
						return nil
					end
					return named()
				end
			)
		end,
	}
end

return M
