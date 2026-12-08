-- Settings → Shortcuts: every shortcut Nia has, grouped as the shipping
-- app's page groups them, each with its keys. The list is the app's own
-- table of rules (screens/shell/keymap `RULES`: `{ id, title, key, group,
-- menu }` in display order), which its `ui.command`s are declared from, so
-- the page can't drift from what the keys do. Each shortcut is searchable.
--
-- Rebinding, as the shipping app's page (crates/ui settings/shortcuts.rs):
-- click a combination and press a new one (Escape cancels); one another
-- command holds is refused, the page saying whose it is (`ui.shortcut_owner`,
-- through keymap.owner); Reset on a row rebound, Restore defaults for all.
-- The commands' keys follow the bindings (keymap.key), so a rebind works at
-- once, menu bar and all, with no reload.
--
-- The page's head is t3code's (Settings → Shortcuts): the filter over the
-- shortcuts and the file they are kept in, opened to edit. Adding one is a
-- row of its own, at the head of the list: the command, the keys taken for
-- it, and Save. Each row says where its shortcut applies, on a line of its
-- own under the name — "When", and the context it holds in, in English: a
-- condition is written with the context's own name (`terminalFocus`,
-- `!terminalFocus`), so the choices keep to it, as t3code's do.

local ds = require("@ds")
local Shortcut = require("@ds/shortcut_recorder")
local search = require("@app/screens/settings/search")
local host = require("@app/screens/settings/host")

local M = {}

M.ID = "shortcuts"
M.TITLE = "Shortcuts"

export type Key = { id: string, title: string, key: string?, group: string?, menu: string? }
export type Group = { name: string, keys: { Key } }

-- The app's rules, or none while they aren't there yet.
local function rules(): { Key }
	local ok, keymap = pcall(require, "@app/screens/shell/keymap")
	local list = if ok and type(keymap) == "table" then (keymap :: any).RULES else nil
	return if type(list) == "table" then list :: { Key } else {}
end

-- The app's names for a shortcut and a group in the locale shown
-- (keymap.title, keymap.group_title: read where they're drawn), else as
-- given.
local function shell_keymap(): any
	local ok, k = pcall(require, "@app/screens/shell/keymap")
	return if ok and type(k) == "table" then k else nil
end
local function title_of(k: Key): string
	local s = shell_keymap()
	return if s and s.title then s.title(k) else k.title
end
local function group_of(group: string): string
	local s = shell_keymap()
	return if s and s.group_title then s.group_title(group) else group
end
-- The same as messages, for the search (read in the locale it's run in): a
-- shortcut's, where the catalog has one, else its English.
local function title_message(k: Key): string | Message
	local n = string.match(k.id, "^shell%.session_(%d+)$")
	if n then
		return ui.t("shell.keys.title.session_n", { i = n })
	end
	local key = `shell.keys.title.{(string.gsub(k.id, "%.", "_"))}`
	-- (Asked once, to know it's there: not drawn.)
	return if ui.t(key):get() ~= key then ui.t(key) else k.title
end
local GROUP_KEYS: { [string]: string } = {
	Sessions = "shell.keys.group.sessions",
	Panels = "shell.keys.group.panels",
	Go = "shell.keys.group.go",
	App = "shell.keys.group.app",
}
local function group_message(group: string?): (string | Message)?
	local key = if group then GROUP_KEYS[group] else nil
	return if key then ui.t(key) else group
end

-- What the page's filter looks for: a name, a key, a group.
local query = ui.state("settings_shortcuts_query", "")

local function trimmed(s: string): string
	return string.match(s, "^%s*(.-)%s*$") or ""
end

-- The person's own rules, as they stand (read, so a row follows a rebind).
local function own_map(): { [string]: { key: string?, when: string? } }
	local s = shell_keymap()
	if not (s and s.overrides) then
		return {}
	end
	return s.overrides:get()
end

-- The key a rule has of its own: the person's own, or Nia's ("" for none).
local function key_of(k: Key, map: { [string]: { key: string?, when: string? } }): string
	local own = map[k.id]
	if own and own.key ~= nil then
		return own.key
	end
	return k.key or ""
end

-- Whether the filter leaves a shortcut.
local function matches(k: Key, own: string, q: string): boolean
	if q == "" then
		return true
	end
	local hay = string.lower(`{title_of(k)} {own} {k.group or ""}`)
	return string.find(hay, q, 1, true) ~= nil
end

-- The groups, in the shipping app's order; any other after them. Only the
-- shortcuts with a key of their own (Nia's, or the person's: one given a key
-- in the dialog above shows among them), and the ones the filter leaves.
local ORDER = { "Sessions", "Panels", "Go", "App" }

local function grouped(q: string, map: { [string]: { key: string?, when: string? } }): { Group }
	local by: { [string]: { Key } } = {}
	local names: { string } = {}
	for _, k in rules() do
		local own = key_of(k, map)
		if own ~= "" and matches(k, own, q) then
			local g = k.group or "App"
			if not by[g] then
				by[g] = {}
				table.insert(names, g)
			end
			table.insert(by[g], k)
		end
	end
	local out: { Group } = {}
	local seen: { [string]: boolean } = {}
	for _, g in ORDER do
		if by[g] then
			table.insert(out, { name = g, keys = by[g] })
			seen[g] = true
		end
	end
	for _, g in names do
		if not seen[g] then
			table.insert(out, { name = g, keys = by[g] })
		end
	end
	return out
end

-- The shortcuts the page shows now: the filter's, and the person's own keys
-- with them.
local groups = ui.computed(function(): { Group }
	return grouped(string.lower(trimmed(query:get())), own_map())
end)

-- Each shortcut, searchable by its name and its group.
do
	local rows = {}
	for _, k in rules() do
		if k.key then
			table.insert(rows, { key = `key_{k.id}`, title = title_message(k), section = group_message(k.group), terms = ui.t("settings.shortcuts.row_terms") })
		end
	end
	table.insert(rows, {
		key = "key_appshot",
		title = ui.t("settings.shortcuts.appshot.label"),
		section = ui.t("settings.shortcuts.appshot.section"),
		terms = ui.t("settings.shortcuts.appshot.terms"),
	})
	search.index(M.ID, ui.t("settings.shortcuts.title"), ui.t("settings.shortcuts.terms"), rows)
end

-- The Appshot hotkey (screens/chat/appshots): the host's, working while
-- another app is in front, not a menu command, so not in the shell's table.
-- Shown while Appshots are on, as it stands; changed in Settings → Appshots.
local function appshot(): Node?
	local ok, appshots = pcall(require, "@app/screens/chat/appshots")
	if not ok or type(appshots) ~= "table" or not (appshots :: any).shortcut then
		return nil
	end
	local a = appshots :: any
	return ui.show(a.enabled, ds.Settings.Section {
		title = ui.t("settings.shortcuts.appshot.section") :: any,
		ds.Settings.Group {
			search.anchor("key_appshot", ds.Settings.Row {
				label = ui.t("settings.shortcuts.appshot.label") :: any,
				description = ui.t("settings.shortcuts.appshot.description") :: any,
				control = ui.row {
					gap = "$space.2",
					items = "center",
					-- (The keys as set: a new one is a new Kbd.)
					ui.presence(function(): string
						return a.shortcut:get()
					end, function(keys: string): Node
						return ds.Kbd { keys = keys }
					end),
					ds.Button {
						ui.t("settings.shortcuts.appshot.change"),
						tone = "ghost",
						size = "sm",
						on_click = function()
							require("@app/screens/shell/route").settings("appshots")
						end,
					},
				},
			}),
		},
	})
end

-- The shortcut being recorded (its id), and what the last refused one said.
local recording = ui.state("settings_shortcuts_recording", nil :: string?)
local notice = ui.state("settings_shortcuts_notice", nil :: string?)

-- Who holds a combination, by name: a shortcut of the shell's in the
-- locale shown, else the command's id (a plugin's).
local function owner_name(owner: string): string
	local s = shell_keymap()
	local k = if s then s.get(owner) else nil
	return if k then title_of(k) else owner
end

-- The context a rule applies in, as Settings offers it: always, or one name
-- or its negation at a time (`terminalFocus`, `!terminalFocus`) — most of
-- what a rule needs. One written as an expression (the table's, or in
-- `keymap.set_when` by hand) shows as it stands, and stays until another is
-- picked.
local when_states: { [string]: State<string> } = {}
local function when_state(s: any, id: string): State<string>
	local st = when_states[id]
	if not st then
		local rule = s.rule(id)
		st = ui.state(`settings_shortcuts_when_{id}`, (if rule then rule.when else nil) or "")
		when_states[id] = st
	end
	-- (The person's own rules, read: a condition written elsewhere — the
	-- dialog, the file, the row's own choice — shows here. One effect a
	-- build, as a row's anchor has.)
	ui.effect(function()
		if s.overrides then
			s.overrides:get()
		end
		local now = s.rule(id)
		local want = (if now then now.when else nil) or ""
		if st:peek() ~= want then
			st:set(want)
		end
	end)
	return st
end

-- The choices there are: always, then each context and its negation. Made
-- once a page, their names in English, as t3code's are: a condition is
-- written with the name itself, so the two always agree.
local CONTEXTS: { any }? = nil
local function conditions(s: any): { any }
	if CONTEXTS then
		return CONTEXTS :: { any }
	end
	local out: { any } = { { value = "", label = "Always" } }
	for _, c in s.CONTEXTS do
		local name = s.context_title(c.name)
		table.insert(out, { value = c.name, label = name })
		table.insert(out, { value = `!{c.name}`, label = `Not {name}` })
	end
	CONTEXTS = out
	return out
end

-- The choices, or none while the shell's table isn't there.
local function context_list(): { any }?
	local s = shell_keymap()
	return if s and s.CONTEXTS then conditions(s) else nil
end

-- The choices, with the person's own written one among them when it is
-- none of them (`terminalOpen && !terminalFocus`): shown as it stands.
local function options_for(list: { any }, now: string): { any }
	for _, o in list do
		if o.value == now then
			return list
		end
	end
	local out = { { value = now, label = now } }
	for _, o in list do
		table.insert(out, o)
	end
	return out
end

-- The condition a rule applies in, on its own line under its name: "When"
-- and the choice — a word and a chevron, as t3code draws it. A rule with one
-- written out (`terminalOpen && !terminalFocus`) shows it as it stands.
local function condition(k: Key, list: { any }?): Node?
	local s = shell_keymap()
	if not (list and s and s.rule and s.set_when) then
		return nil
	end
	local id = k.id
	local state = when_state(s, id)
	return ui.row {
		gap = "$space.2",
		items = "center",
		ui.text {
			"When",
			text_size = "$font.size.sm",
			line_height = "$font.line.sm",
			color = "$text.tertiary",
		},
		ds.Select {
			value = state,
			options = function(): { any }
				return options_for(list, state:get())
			end,
			size = "sm",
			-- (A word with a chevron, not a field: as t3code draws it. Named
			-- for the shortcut it is on: a page of them says "When" thirty
			-- times over.)
			plain = true,
			name = ui.t("settings.shortcuts.when.for", { name = title_of(k) }),
			on_change = function(value: string)
				notice:set(nil)
				s.set_when(id, value)
			end,
		},
	}
end

-- Adding a keybinding: a row of its own at the head of the list (t3code),
-- the command and the keys taken for it, and Save. A command with none of
-- its own is where it starts; one already bound is rebound, refused as a
-- row's recorder is when another holds them.
local adding = ui.state("settings_shortcuts_adding", false)
local add_id = ui.state("settings_shortcuts_add_id", "")
local add_combo = ui.state("settings_shortcuts_add_combo", "")
local add_when = ui.state("settings_shortcuts_add_when", "")

-- The commands the row offers: every one of them, with the keys it holds
-- now.
local function commands(): { any }
	local out: { any } = {}
	local map = own_map()
	for _, k in rules() do
		local own = key_of(k, map)
		table.insert(out, {
			value = k.id,
			label = title_of(k),
			description = if own == "" then ui.t("settings.shortcuts.no_key") else Shortcut.shown(own),
		})
	end
	return out
end

-- Where the row starts: a command with no keys of its own.
local function free_command(): string
	local map = own_map()
	for _, k in rules() do
		if key_of(k, map) == "" then
			return k.id
		end
	end
	return ""
end

-- The row a new keybinding is made in, at the head of the list: the command
-- on the left, the keys and Save on the right (t3code's). The condition it
-- applies in is its own, under its name, as every other row's is.
local function new_binding(): Node?
	local s = shell_keymap()
	if not (s and s.bind and s.owner and s.rule) then
		return nil
	end
	local list = context_list()
	return ui.show(function(): boolean
		return adding:get()
	end, ds.Settings.Group {
		ds.Settings.Row {
			label = ui.t("settings.shortcuts.new_binding") :: any,
			-- (The command, the keys and Save take the row's width, not its
			-- usual control cap: a run of controls, not one.)
			control_wide = true,
			-- (Where it applies, under its name: t3code's "When".)
			under = if list
				then ui.row {
					gap = "$space.2",
					items = "center",
					ui.text {
						"When",
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						color = "$text.tertiary",
					},
					ds.Select {
						value = add_when,
						options = function(): { any }
							return options_for(list, add_when:get())
						end,
						size = "sm",
						-- (A word with a chevron, not a field: as the other
						-- rows' own condition is drawn.)
						plain = true,
						name = function(): string
							return ui.t("settings.shortcuts.when.for", {
								name = ui.t("settings.shortcuts.new_binding"):get(),
							}):get()
						end,
						on_change = function(value: string)
							add_when:set(value)
						end,
					},
				}
				else nil,
			control = ui.row {
				gap = "$space.2",
				items = "center",
				shrink = 0,
				ds.Select {
					value = add_id,
					options = commands,
					-- (Unchosen, it says what it is for: a field's
					-- placeholder.)
					placeholder = ui.t("settings.shortcuts.add_command") :: any,
					name = ui.t("settings.shortcuts.add_command") :: any,
					size = "md",
					-- (It takes the rest of the room the keys and Save leave:
					-- a command's name can run long.)
					w_full = true,
					on_change = function(id: string)
						add_id:set(id)
						-- (Its condition follows the command's own, so the
						-- choice under it isn't a lie — "Always" for a rule
						-- that has a `when`.)
						local rule = s.rule(id)
						add_when:set((if rule then rule.when else nil) or "")
					end,
				},
				Shortcut.Recorder {
					value = function(): string
						return add_combo:get()
					end,
					label = function(): string
						local id = add_id:get()
						for _, k in rules() do
							if k.id == id then
								return title_of(k)
							end
						end
						return ui.t("settings.shortcuts.add_keys"):get()
					end :: any,
					-- (Nothing recorded yet: it says so, as a field does.)
					placeholder = ui.t("settings.shortcuts.unassigned") :: any,
					size = "md",
					w = 160,
					on_listening = function(on: boolean)
						if on then
							notice:set(nil)
							recording:set("adding")
						elseif recording:peek() == "adding" then
							recording:set(nil)
						end
					end,
					on_change = function(combo: string)
						add_combo:set(combo)
					end,
				},
				ds.Button {
					ui.t("common.save") :: any,
					tone = "primary",
					size = "md",
					-- (Nothing to save yet: no command, or no keys.)
					disabled = function(): boolean
						return add_id:get() == "" or add_combo:get() == ""
					end,
					on_click = function()
						local id = add_id:peek()
						local combo = add_combo:peek()
						if id == "" or combo == "" then
							return
						end
						-- (Another command holds them: the page says whose.)
						local owner = s.owner(combo, id)
						if owner then
							notice:set(ui.t("settings.shortcuts.taken", { keys = Shortcut.shown(combo), name = owner_name(owner) }):get())
							return
						end
						notice:set(nil)
						s.bind(id, combo)
						-- (The condition is set as it stands, "Always" too: for
						-- a command with a condition of its own, that is the
						-- clearing of it.)
						local when = add_when:peek()
						if s.set_when then
							s.set_when(id, when)
						end
						adding:set(false)
					end,
				},
				-- (The row goes, as it never was.)
				ds.IconButton {
					icon = "close",
					label = ui.t("common.cancel") :: any,
					tone = "quiet",
					size = "md",
					on_click = function()
						notice:set(nil)
						adding:set(false)
					end,
				},
			},
		},
	})
end

-- The page's head, as t3code has it: a filter over the shortcuts, a way to
-- add one, and the file they are kept in — one strip, its edge round them
-- all.
local function toolbar(): Node
	local s = shell_keymap()
	local can_add = s and s.bind and s.owner and s.rule
	return ui.row {
		w_full = true,
		rounded = "$radius.xl",
		border = 1,
		border_color = "$nia.settings.edge",
		p = "$space.2",
		gap = "$space.2",
		items = "center",
		ds.SearchField {
			value = query,
			placeholder = ui.t("settings.shortcuts.search") :: any,
			name = ui.t("settings.shortcuts.search") :: any,
			size = "md",
			w_full = true,
			grow = 1,
		},
		if can_add
			then ds.Button {
				ds.Icon { name = "plus", size = 16 },
				ui.t("settings.shortcuts.add"),
				tone = "secondary",
				size = "md",
				-- (An edge, as the head's own: the button reads as a frame
				-- beside the field, not a wash on the page.)
				border = 1,
				border_color = "$nia.field.edge",
				on_click = function()
					notice:set(nil)
					-- (A row of its own, at the head of the list: the
					-- command, the keys, and Save — as t3code adds one.)
					add_id:set(free_command())
					add_combo:set("")
					add_when:set("")
					adding:set(true)
				end,
			}
			else nil,
		ds.IconButton {
			icon = "file-code",
			label = ui.t("settings.shortcuts.open_file") :: any,
			size = "md",
			tone = "normal",
			border = 1,
			border_color = "$nia.field.edge",
			-- (A box of the field's height, its edge with it, so the three
			-- stand as tall as one another.)
			rounded = "$radius.lg",
			w = "$control.height",
			h = "$control.height",
			on_click = function()
				-- (Settings' way to the host, so a fixture answers it: the file
				-- is kept in the data dir the host knows.)
				local ok, err = pcall(host.invoke, "nia.keybindings.open")
				if not ok then
					notice:set(tostring(err))
				end
			end,
		},
	}
end

-- `id`'s keys: Reset while rebound, then its recorder.
local function binding(k: Key): Node
	local s = shell_keymap()
	if not (s and s.overrides) then
		return ds.Kbd { keys = k.key :: string }
	end
	local id = k.id
	local function keys(): string
		return key_of(k, own_map())
	end
	return ui.row {
		gap = "$space.2",
		items = "center",
		ui.show(function(): boolean
			return s.customized(id)
		end, ds.Button {
			ui.t("settings.shortcuts.reset"),
			tone = "ghost",
			size = "sm",
			label = function(): string
				return ui.t("settings.shortcuts.reset_label", { name = title_of(k), keys = Shortcut.shown(keys()) }):get()
			end,
			on_click = function()
				notice:set(nil)
				s.reset(id)
			end,
		}),
		-- (While it records, every key comes to it, a command's ⌘B included:
		-- ds/shortcut_recorder's `capture_keys`.)
		Shortcut.Recorder {
			value = keys,
			label = function(): string
				return title_of(k)
			end :: any,
			on_listening = function(on: boolean)
				if on then
					notice:set(nil)
					recording:set(id)
				elseif recording:peek() == id then
					recording:set(nil)
				end
			end,
			on_change = function(combo: string)
				local owner = s.owner(combo, id)
				if owner then
					notice:set(ui.t("settings.shortcuts.taken", { keys = Shortcut.shown(combo), name = owner_name(owner) }):get())
					return
				end
				notice:set(nil)
				s.bind(id, combo)
			end,
		},
	}
end

-- One group's section. (Two parameters, not three: a group's rows are built
-- again when the group changes — a shortcut given a key joins the list —
-- rather than kept in place, as a row whose text grows is.)
local function section(g: Group, _i: number): Node
	local name = g.name
	local s = shell_keymap()
	local rows: { Node } = {}
	for _, k in g.keys do
		table.insert(rows, search.anchor(`key_{k.id}`, ds.Settings.Row {
			label = function(): string
				return title_of(k)
			end,
			-- (A shortcut the person made their own, as the Reset beside it
			-- says too: marked.)
			badge = if s and s.customized
				then ui.show(function(): boolean
					return s.customized(k.id)
				end, ds.Badge { ui.t("settings.shortcuts.custom") :: any, size = "sm" })
				else nil,
			-- (Where it applies, under its name: t3code's "When".)
			under = condition(k, context_list()),
			control = binding(k),
		}))
	end
	return ds.Settings.Section {
		title = ui.computed(function(): string
			return group_of(name)
		end) :: any,
		ds.Settings.Group(rows :: any),
	}
end

-- Restore defaults: every shortcut back as Nia has it, shown while any
-- is rebound.
local function restore(): Node?
	local s = shell_keymap()
	if not (s and s.reset_all) then
		return nil
	end
	return ui.show(function(): boolean
		return next(s.overrides:get()) ~= nil
	end, ds.Button {
		tone = "ghost",
		size = "sm",
		ds.Icon { name = "restart", size = 14 },
		ui.t("settings.shortcuts.restore"),
		on_click = function()
			notice:set(nil)
			s.reset_all()
		end,
	})
end

-- The file the person's own rules are kept in too (keybindings.json,
-- src/keybindings.rs): said where they're set, for one written by hand.
local function where_file(): Node?
	local s = shell_keymap()
	if not (s and s.file_path) then
		return nil
	end
	return ui.show(function(): boolean
		return s.file_path() ~= ""
	end, ui.text {
		function(): string
			return ui.t("settings.shortcuts.file", { path = s.file_path() }):get()
		end,
		px = ds.Settings.inset(),
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		color = "$text.tertiary",
		wrap = true,
	})
end

function M.view(): Node
	local body: { Node } = { toolbar() }
	-- (The row a new keybinding is made in, at the head of the list.)
	local pending = new_binding()
	if pending then
		table.insert(body, pending)
	end
	-- (The shortcuts the filter leaves, their groups as t3code's list has
	-- them.)
	table.insert(body, ui.each(groups, section, {
		key = function(g: Group): string
			return g.name
		end,
		w_full = true,
		gap = "$space.6",
	}))
	if #rules() == 0 then
		table.insert(body, ds.EmptyState {
			icon = "keyboard",
			title = ui.t("settings.shortcuts.empty_title") :: any,
			body = ui.t("settings.shortcuts.empty_body") :: any,
			size = "sm",
		})
	else
		-- (Something is looked for that no shortcut has.)
		table.insert(body, ui.show(function(): boolean
			return #groups:get() == 0
		end, ds.EmptyState {
			icon = "search",
			title = ui.t("settings.shortcuts.nothing_found") :: any,
			body = ui.t("settings.shortcuts.nothing_found_body") :: any,
			size = "sm",
		}))
	end
	local appshot_section = appshot()
	if appshot_section then
		table.insert(body, appshot_section)
	end
	local where = where_file()
	if where then
		table.insert(body, where)
	end
	-- (A rule's condition is its own, in its row: the page's foot keeps
	-- only what the whole page answers (Restore defaults).)
	local foot: { Node } = {}
	local restored = restore()
	if restored then
		table.insert(foot, restored)
	end
	local page = ds.Settings.Page {
		title = ui.t("settings.shortcuts.title") :: any,
		-- (While one records, how to stop; a refusal, whose it is.)
		description = function(): string
			if recording:get() then
				return ui.t("settings.shortcuts.recording"):get()
			end
			return notice:get() or ui.t("settings.shortcuts.description"):get()
		end :: any,
		trail = if #foot > 0 then ui.row { gap = "$space.2", items = "center", table.unpack(foot) } else nil,
		table.unpack(body),
	}
	return page
end

return M
