-- Controls for the native colour window. This host stays legible even
-- when editing a low-contrast theme. The owner is the live preview.
local ds = require("@ds")
local palettes = require("@ds/palettes")
local control = require("@ds/control")
local smart = require("@self/smart")
local sample = require("@self/sample")

local M = {}

M.host = {
	preview = function(value: any)
		ui.invoke("themes.preview", value or ui.null)
	end,
	apply = function(payload: any): any
		return ui.call("themes.apply", payload)
	end,
	cancel = function()
		ui.invoke("close")
	end,
}

local draft = ui.state("themes_editor_draft", {} :: any)
local name = ui.state("themes_editor_name", "")
local hex = ui.state("themes_editor_hex", "")

-- Array order is the catalogue's. Keep invalid (slot 12) even though
-- zgx doesn't yet have a syntax token for it.
local groups = {
	ui = {
		"accent", "background", "pane", "group",
		"popup", "field", "shell", "card",
		"text", "muted", "faint", "raised",
		"success", "warning", "danger", "terminal",
	},
	data = { "accent", "info", table.unpack(palettes.SERIES) },
	syntax = { "comment", "keyword", "string", "number", "type", "function", "property", "variable", "punctuation", "tag", "attribute", "invalid" },
	ansi = { "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
		"bright_black", "bright_red", "bright_green", "bright_yellow", "bright_blue", "bright_magenta", "bright_cyan", "bright_white" },
}
-- The picker shows a suggested starting colour for an automatic surface.
-- Merely inspecting it must not materialise an override in the saved theme.
local automatic = { pane = true, group = true, popup = true, field = true }
local function read(p: any, key: string): string
	local syntax = table.find(groups.syntax, key)
	if syntax then return p.syntax[syntax] end
	local ansi = table.find(groups.ansi, key)
	if ansi then return p.ansi[ansi] end
	local series = table.find(palettes.SERIES, key)
	if series then return palettes.series(p)[series] end
	if p[key] then return p[key] end
	if key == "info" then return palettes.series(p)[6] or p.accent end
	if key == "pane" then return p.background end
	if key == "popup" then return palettes.mix(p.card, p.raised, if p.kind == "light" then 0.02 else 0.34) end
	return p.card
end

local function change(source: any, key: string, value: string?): any
	local p = table.clone(source)
	local series = table.find(palettes.SERIES, key)
	if series then
		p.info = read(source, "info")
		p.series = table.clone(palettes.series(source))
		p.series[series] = value
		return p
	end
	for _, g in { "syntax", "ansi" } do
		local index = table.find(groups[g], key)
		if index then
			if g == "ansi" then p.series = palettes.series(source) end
			p[g] = table.clone(p[g])
			p[g][index] = value
			return p
		end
	end
	p[key] = value
	return p
end

local function canonical(color: string): string
	local value = string.lower(color)
	return if #value == 9 and value:sub(8) == "ff" then value:sub(1, 7) else value
end

local function t(key: string)
	return ui.t(`themes.editor.{key}`)
end

local function copy(p: any): any
	local out = table.clone(p)
	if p.id == `nia-{p.kind}` then
		out.inheritNia = true
	end
	out.id = "draft"
	out.shell = p.shell or p.background
	out.card = p.card or p.background
	out.terminal = p.terminal or p.background
	-- For a template with no ANSI colours, as catalog::Palette::variant
	-- would fill them in on save.
	if not p.ansi then
		local row = { p.faint, p.danger, p.success, p.warning, p.accent, p.syntax[2], p.syntax[5], p.text }
		out.ansi = table.clone(row)
		out.ansi[9] = p.muted
		for i = 2, 8 do
			out.ansi[i + 8] = row[i]
		end
	end
	return out
end

local function valid(): boolean
	local value = hex:get()
	return (#value == 7 or #value == 9) and string.match(value, "^#%x+$") ~= nil
end

-- Pick a hue at a light, medium or deep step of the design palette.
-- As with the sliders, a new RGB value leaves an authored alpha alone.
local function alpha(): string
	return if valid() then string.sub(hex:peek(), 8) else ""
end

local function swatches(): Node
	local step = ui.use_state("500")
	local colors = {}
	for _, hue in { "gray", "red", "orange", "amber", "lime", "green", "teal", "cyan", "blue", "indigo", "purple", "pink" } do
		local function token(): string
			return `palette.{hue}.{step:get()}`
		end
		local function value(): string
			return string.sub(ui.theme.get(token()) :: string, 1, 7)
		end
		table.insert(colors, ui.button {
			id = `editor-hue-{hue}`, label = value, w = 22, h = 22, rounded = "$radius.full",
			tooltip = ui.text { value, color = "$text.primary", text_size = "$font.size.sm" },
			border = 1, border_color = "$border.strong", focus = control.ring, hover = { border_color = "$text.primary" },
			bg = function() return `${token()}` end,
			on_click = function() hex:set(value() .. alpha()) end,
		})
	end
	return ui.row {
		w_full = true, items = "center", gap = "$space.2",
		ui.row { grow = 1, items = "center", justify = "between", table.unpack(colors) },
		ds.Segmented { value = step, label = t("shade"), options = {
			{ value = "100", label = t("pale") }, { value = "500", label = t("mid") }, { value = "900", label = t("deep") },
		} },
	}
end

M.View = ui.component(function(props: { info: any }): Node
	local info = props.info
	local seed = {}
	for k, p in info.slots do
		seed[k] = copy(p)
	end
	draft:set(seed)
	name:set(info.name)
	local busy = ui.use_state(false)
	local problem = ui.use_state("")
	local live = ui.use_state(true)
	local start = info.kind
	local kind = ui.use_state(if seed[start] then start elseif seed.light then "light" else "dark")
	local group = ui.use_state("ui")
	local scene = ui.use_state("all")
	local selected = ui.use_state("accent")
	local undo = ui.use_state({} :: any)
	-- A very light anchor can produce a darker window. Keep the user's
	-- input separate from the live preview while moving between sliders.
	local light = ui.use_state(if seed.light then smart.light_base(seed.light) else nil)
	local follow = ui.use_state(true)
	ui.effect(function()
		local key = selected:get()
		if automatic[key] then follow:set(draft:get()[kind:get()][key] == nil) end
	end)
	local rgb = { ui.use_state(0), ui.use_state(0), ui.use_state(0) }
	local report = ui.use_state("")
	local low_contrast = ui.use_state(false)
	local adjustments = ui.use_state({} :: { palettes.Fix })
	local function input(key: string, track: boolean): string
		local k = if track then kind:get() else kind:peek()
		if key == "background" and k == "light" then
			local g = if track then group:get() else group:peek()
			local base = if track then light:get() else light:peek()
			if g == "smart" and base then return base.background end
		end
		return read(if track then draft:get()[k] else draft:peek()[k], key)
	end
	local function pick(key: string)
		selected:set(key)
		hex:set(input(key, false))
	end
	local function update(k: string, p: any)
		local original = seed[k]
		if p.inheritNia then
			p.autoInk = if p.accent ~= original.accent or p.danger ~= original.danger then true else original.autoInk
		end
		draft:set_key(k, p)
	end
	local function generate(p: any, key: string?)
		local k, scope = kind:peek(), scene:peek()
		local before = undo:peek()[k]
		-- One snapshot per gesture series, even for hundreds of slider ticks.
		if not before or before.scene ~= scope then
			undo:set_key(k, { scene = scope, palette = draft:peek()[k], base = light:peek() })
		end
		if k == "light" and key == "background" then light:set({ background = p.background }) end
		update(k, smart.generate(p, scope, light:peek()))
	end
	local function restore()
		local k = kind:peek()
		local before = undo:peek()[k]
		if not before then return end
		draft:set_key(k, before.palette)
		if k == "light" then light:set(before.base) end
		undo:set_key(k, nil)
		pick(selected:peek())
	end
	local function edit(value: string?)
		local k, key = kind:peek(), selected:peek()
		local p = change(draft:peek()[k], key, value)
		if group:peek() == "smart" then
			generate(p, key)
		else
			-- A later manual correction must never be erased by an old undo.
			undo:set_key(k, nil)
			if k == "light" and (key == "background" or key == "pane") then light:set(smart.light_base(p)) end
			update(k, p)
		end
	end
	ui.effect(function()
		local g = group:get()
		pick(if g == "smart" then smart.anchors[scene:get()][1] else groups[g][1])
	end)
	ui.effect(function()
		kind:get()
		pick(selected:peek())
	end)
	ui.effect(function()
		if not valid() then return end
		local value = canonical(hex:get())
		for i, channel in rgb do
			channel:set(tonumber(string.sub(value, i * 2, i * 2 + 1), 16) or 0)
		end
		if value ~= canonical(input(selected:peek(), false)) then
			edit(value)
		end
	end)
	-- Keep a fixed accent until the user actually edits the theme accent.
	-- Resetting it undoes the override without changing the preference.
	local function use_accent(): boolean
		if info.preset then
			for k, p in draft:get() do
				if p.accent ~= seed[k].accent then return true end
			end
		end
		return false
	end
	ui.effect(function()
		local k = kind:get()
		local p = draft:get()[k]
		if not busy:get() then
			M.host.preview(if live:get() then { palette = p, useAccent = use_accent() } else nil)
		end
		local tokens, fixes = palettes.tokens(p, info.defaults[k])
		ui.theme.register { name = `editor-sample-{k}`, type = k :: any, extends = `nia-{k}`, tokens = tokens }
		adjustments:set(fixes)
		local ink = tokens["text.primary"] or p.text
		local lowest, surface = palettes.contrast(ink, p.background), "background"
		for _, key in { "shell", "pane", "card", "group", "popup", "field" } do
			if p[key] then
				local ratio = palettes.contrast(ink, p[key])
				if ratio < lowest then lowest, surface = ratio, key end
			end
		end
		low_contrast:set(lowest < 4.5)
		if lowest < 4.5 then
			report:set(ui.t("themes.editor.low_contrast", {
				surface = t(`role.{surface}`):get(), ratio = string.format("%.2f", lowest),
			}):get())
		else
			report:set(ui.t("themes.editor.contrast", { ratio = string.format("%.2f", lowest), count = #fixes }):get())
		end
	end)
	local function save()
		if busy:peek() or not valid() or not string.find(name:peek(), "%S") then return end
		local payload = table.clone(draft:peek())
		payload.name = name:peek()
		payload.useAccent = use_accent()
		if kind:peek() ~= start then payload.scheme = kind:peek() end
		problem:set("")
		busy:set(true)
		M.host.apply(payload):after(function()
			-- The host closes this window after publishing the new selection.
		end, function(err: any)
			busy:set(false)
			problem:set(tostring(if type(err) == "table" then err.message else err))
		end)
	end

	local function tile(key: string): Node
		local function on(): boolean
			return selected:get() == key
		end
		local label = t(`role.{key}`)
		local compact = table.find(groups.ansi, key) ~= nil
		return ui.button {
			id = `editor-{key}`, label = label, grow = 1, basis = 0, min_w = 0, h = 30,
			rounded = "$radius.md", gap = "$space.1", px = if compact then "$space.1" else "$nia.space.tight",
			items = "center", justify = "start",
			bg = function() return if on() then "$nia.tone.accent.wash" else "$nia.secondary.bg" end,
			border = 1, border_color = function() return if on() then "$accent" else "$border.subtle" end,
			hover = { bg = "$hover" }, focus = control.ring, on_click = function() pick(key) end,
			ui.div {
				w = 15, h = 15, rounded = "$radius.sm", shrink = 0, border = 1, border_color = "$border.strong",
				bg = function() return ui.raw(input(key, true), "the colour being edited, before contrast correction") end,
			},
			ui.text { label, text_size = if compact then "$font.size.xs" else "$font.size.sm", color = "$text.primary", truncate = true },
		}
	end
	local function smart_controls(): Node
		return ui.column {
			w_full = true, gap = "$space.2",
			ds.Segmented { value = scene, label = t("scope"), fill = true, options = {
				{ value = "all", label = t("all") }, { value = "interface", label = t("interface") },
				{ value = "code", label = t("code") }, { value = "terminal", label = t("terminal") },
			} },
			ui.presence(function() return scene:get() end, function(scope: string): Node
				local keys = smart.anchors[scope]
				return ui.row { w_full = true, gap = "$space.1", tile(keys[1]), tile(keys[2]), tile(keys[3]) }
			end, { w_full = true }),
			sample.view(kind, scene),
			ui.row {
				w_full = true, items = "center", gap = "$space.2",
				ui.text {
					function()
						if selected:get() == "background" then
							local p = draft:get()[kind:get()]
							if p.pane then
								return ui.t("themes.editor.layers", { window = p.background, pane = p.pane }):get()
							end
						end
						return t(`scope_help.{scene:get()}`):get()
					end,
					grow = 1, basis = 0, min_w = 0, color = "$text.secondary", text_size = "$font.size.sm", wrap = true,
				},
				ds.Button { t("undo"), tone = "ghost", size = "sm", on_click = restore,
					disabled = function() return not undo:get()[kind:get()] end },
				ds.Button { t("generate"), tone = "secondary", size = "sm",
					disabled = function() return not valid() end,
					on_click = function() generate(draft:peek()[kind:peek()]) end },
			},
		}
	end
	local function grid(g: string): Node
		if g == "smart" then return smart_controls() end
		local rows = {}
		local keys = groups[g]
		for i = 1, #keys, 4 do
			table.insert(rows, ui.row {
				w_full = true, gap = "$space.1", tile(keys[i]), tile(keys[i + 1]), tile(keys[i + 2]), tile(keys[i + 3]),
			})
		end
		return ui.column { w_full = true, gap = "$space.1", table.unpack(rows) }
	end
	local function channel(i: number, label: string): Node
		return ui.row {
			grow = 1, basis = 0, min_w = 0, gap = "$space.1", items = "center",
			ui.text { label, text_size = "$font.size.sm", color = "$text.secondary" },
			ds.Slider {
				value = rgb[i], label = label, min = 0, max = 255, step = 1, grow = 1,
				on_change = function()
					hex:set(string.format("#%02x%02x%02x%s", rgb[1]:peek(), rgb[2]:peek(), rgb[3]:peek(), alpha()))
				end,
			},
		}
	end
	local options = {}
	for _, k in { "light", "dark" } do
		if seed[k] then
			table.insert(options, { value = k, label = ui.t(`settings.appearance.scheme.{k}`) })
		end
	end
	local controls = ui.column {
		w_full = true, gap = "$space.3", px = "$space.4", pt = "$space.4", pb = "$space.2",
		ui.row {
			items = "center", gap = "$space.2", w_full = true,
			ds.Switch { value = live, label = t("live") },
			ui.text { t("live"), color = "$text.primary", weight = "$font.weight.medium", grow = 1 },
			ds.Segmented { value = kind, label = ui.t("settings.appearance.scheme.label"), options = options },
		},
		ui.row {
			w_full = true, items = "center", gap = "$space.2",
			ui.text {
				report, grow = 1, basis = 0, min_w = 0, text_size = "$font.size.sm", wrap = true,
				color = function() return if low_contrast:get() then "$nia.tone.warning.ink" else "$text.secondary" end,
			},
			ui.text {
				function()
					local key = selected:get()
					local ansi = table.find(groups.ansi, key)
					local role = if ansi then `terminal.ansi.{ansi - 1}`
						elseif table.find(groups.syntax, key) then `nia.syntax.{key}`
						elseif table.find(palettes.SERIES, key) then `nia.visual.series.{key}`
						else ({ text = "text.primary", muted = "text.secondary", faint = "text.tertiary" })[key] or key
					for _, fix in adjustments:get() do
						if fix.role == role or fix.role == `{role} ink` then
							return ui.t("themes.editor.adjusted", { color = fix.to }):get()
						end
					end
					return ""
				end,
				color = "$text.primary", text_size = "$font.size.sm",
			},
		},
		ds.Segmented { value = group, label = t("group"), fill = true, options = {
			{ value = "smart", label = t("smart") }, { value = "ui", label = t("ui") }, { value = "syntax", label = t("syntax") },
			{ value = "ansi", label = "ANSI 16" }, { value = "data", label = t("data") },
		} },
		ui.presence(function() return group:get() end, grid, { w_full = true }),
		swatches(),
		ui.row {
			w_full = true, items = "center", gap = "$space.2",
			ui.div {
				w = 26, h = 26, rounded = "$radius.md", border = 1, border_color = "$border.strong",
				bg = function()
					return ui.raw(input(selected:get(), true), "selected colour before correction")
				end,
			},
			ds.TextField { value = hex, name = t("hex"), w = 118, select_on_focus = true },
			channel(1, "R"), channel(2, "G"), channel(3, "B"),
			ds.Button { tone = "ghost", size = "sm", on_click = function()
				local key, original = selected:peek(), seed[kind:peek()]
				if automatic[key] then
					edit(original[key])
					pick(key)
				else
					hex:set(read(original, key))
				end
			end, t("reset") },
		},
		ui.text {
			function()
				if problem:get() ~= "" then return problem:get() end
				if not valid() then return t("invalid"):get() end
				local key = selected:get()
				if group:get() == "smart" then return t("smart_help"):get() end
				if table.find(groups.ansi, key) then return t("ansi_help"):get() end
				if key == "invalid" then return t("reserved"):get() end
				if table.find(palettes.SERIES, key) then return t("series_help"):get() end
				if table.find(groups.syntax, key) then return t("syntax_help"):get() end
				return t(`help.{key}`):get()
			end,
			color = function() return if problem:get() ~= "" or not valid() then "$nia.tone.danger.ink" else "$text.secondary" end,
			text_size = "$font.size.sm", wrap = true, live = "polite",
		},
		ui.show(function() return automatic[selected:get()] == true end, ui.row {
			w_full = true, gap = "$space.2", items = "center",
			ds.Switch {
				label = t("auto"),
				value = follow,
				on_change = function(auto: boolean)
					edit(if auto then nil else read(draft:peek()[kind:peek()], selected:peek()))
					pick(selected:peek())
				end,
			},
			ui.text { t("auto"), color = "$text.secondary", text_size = "$font.size.sm" },
		}),
		ui.show(function() return info.preset or kind:get() ~= start end, ui.text {
			function()
				local notes = {}
				if info.preset then
					table.insert(notes, t(if use_accent() then "replace_accent" else "preset"):get())
				end
				if kind:get() ~= start then
					table.insert(notes, t(`apply_{kind:get()}`):get())
				end
				return table.concat(notes, " ")
			end,
			color = "$nia.tone.warning.ink", text_size = "$font.size.sm", wrap = true,
		}),
	}
	return ui.column {
		id = "theme-editor", w_full = true, h_full = true, bg = "$nia.window",
		on_key = function(e)
			if e.key == "Escape" and not (e.shift or e.cmd or e.alt or e.ctrl) then
				if not busy:peek() then M.host.cancel() end
				return true
			end
			return false
		end,
		ui.scroll { grow = 1, min_h = 0, w_full = true, controls },
		ui.div { w_full = true, h = 1, bg = "$border" },
		ui.row {
			w_full = true, p = "$space.4", items = "center", gap = "$space.2", shrink = 0,
			ds.TextField { value = name, name = ui.t("themes.page.name"), placeholder = t("name"), grow = 1, select_on_focus = true },
			ds.Button { ui.t("common.cancel"), tone = "secondary", disabled = busy, on_click = M.host.cancel },
			ds.Button {
				t("save"), busy = busy, on_click = save,
				disabled = function() return not valid() or not string.find(name:get(), "%S") end,
			},
		},
	}
end)

return M
