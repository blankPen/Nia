-- Controls for the native colour window. This host stays legible even
-- when editing a low-contrast theme. The owner is the live preview.
local ds = require("@ds")
local palettes = require("@ds/palettes")
local control = require("@ds/control")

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
	ui = { "accent", "background", "shell", "card", "raised", "text", "muted", "faint", "success", "warning", "danger", "terminal" },
	syntax = { "comment", "keyword", "string", "number", "type", "function", "property", "variable", "punctuation", "tag", "attribute", "invalid" },
	ansi = { "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
		"bright_black", "bright_red", "bright_green", "bright_yellow", "bright_blue", "bright_magenta", "bright_cyan", "bright_white" },
}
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
	local selected = ui.use_state(1)
	local rgb = { ui.use_state(0), ui.use_state(0), ui.use_state(0) }
	local report = ui.use_state("")
	local adjustments = ui.use_state({} :: { palettes.Fix })
	local function read(p: any, g: string, i: number): string
		return if g == "ui" then p[groups.ui[i]] else p[g][i]
	end
	local function pick(i: number)
		selected:set(i)
		hex:set(read(draft:peek()[kind:peek()], group:peek(), i))
	end
	ui.effect(function()
		-- Start each group at its first role. Keep the same role when
		-- switching between the two schemes.
		group:get()
		pick(1)
	end)
	ui.effect(function()
		kind:get()
		pick(selected:peek())
	end)
	ui.effect(function()
		if not valid() then
			return
		end
		-- Compare the canonical colour the library will read back. Merely
		-- typing upper case or an explicit FF must not switch off a preset.
		local value = string.lower(hex:get())
		if #value == 9 and string.sub(value, 8) == "ff" then
			value = string.sub(value, 1, 7)
		end
		for i, channel in rgb do
			channel:set(tonumber(string.sub(value, i * 2, i * 2 + 1), 16) or 0)
		end
		local k, g, i = kind:peek(), group:peek(), selected:peek()
		local current = draft:peek()
		if value == read(current[k], g, i) then
			return
		end
		local p = table.clone(current[k])
		if g == "ui" then
			p[groups.ui[i]] = value
		else
			p[g] = table.clone(p[g])
			p[g][i] = value
		end
		draft:set_key(k, p)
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
		adjustments:set(fixes)
		local ratio = palettes.contrast(tokens["text.primary"] or p.text, p.background)
		report:set(ui.t("themes.editor.contrast", { ratio = string.format("%.2f", ratio), count = #fixes }):get())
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

	local function tile(g: string, i: number): Node
		local function on(): boolean
			return selected:get() == i
		end
		local label = t(`role.{groups[g][i]}`)
		local compact = g == "ansi"
		return ui.button {
			id = `editor-{groups[g][i]}`, label = label, grow = 1, basis = 0, min_w = 0, h = 30,
			rounded = "$radius.md", gap = "$space.1", px = if compact then "$space.1" else "$nia.space.tight",
			items = "center", justify = "start",
			bg = function() return if on() then "$nia.tone.accent.wash" else "$nia.secondary.bg" end,
			border = 1, border_color = function() return if on() then "$accent" else "$border.subtle" end,
			hover = { bg = "$hover" }, focus = control.ring, on_click = function() pick(i) end,
			ui.div {
				w = 15, h = 15, rounded = "$radius.sm", shrink = 0, border = 1, border_color = "$border.strong",
				bg = function() return ui.raw(read(draft:get()[kind:get()], g, i), "the colour being edited, before contrast correction") end,
			},
			ui.text { label, text_size = if compact then "$font.size.xs" else "$font.size.sm", color = "$text.primary", truncate = true },
		}
	end
	local function grid(g: string): Node
		local rows = {}
		for i = 1, #groups[g], 4 do
			table.insert(rows, ui.row {
				w_full = true, gap = "$space.1", tile(g, i), tile(g, i + 1), tile(g, i + 2), tile(g, i + 3),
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
			ui.text { report, grow = 1, color = "$text.secondary", text_size = "$font.size.sm", wrap = true },
			ui.text {
				function()
					local g, i = group:get(), selected:get()
					local key = groups[g][i]
					local role = if g == "ansi" then `terminal.ansi.{i - 1}`
						elseif g == "syntax" then `nia.syntax.{key}`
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
			{ value = "ui", label = t("ui") }, { value = "syntax", label = t("syntax") }, { value = "ansi", label = "ANSI 16" },
		} },
		ui.presence(function() return group:get() end, grid, { w_full = true }),
		swatches(),
		ui.row {
			w_full = true, items = "center", gap = "$space.2",
			ui.div {
				w = 26, h = 26, rounded = "$radius.md", border = 1, border_color = "$border.strong",
				bg = function()
					return ui.raw(read(draft:get()[kind:get()], group:get(), selected:get()), "selected colour before correction")
				end,
			},
			ds.TextField { value = hex, name = t("hex"), w = 118, select_on_focus = true },
			channel(1, "R"), channel(2, "G"), channel(3, "B"),
			ds.Button { tone = "ghost", size = "sm", on_click = function()
				hex:set(read(seed[kind:peek()], group:peek(), selected:peek()))
			end, t("reset") },
		},
		ui.text {
			function()
				if problem:get() ~= "" then return problem:get() end
				if not valid() then return t("invalid"):get() end
				local g, i = group:get(), selected:get()
				if g == "ui" then return t(`help.{groups.ui[i]}`):get() end
				if g == "syntax" and i == 12 then return t("reserved"):get() end
				return if g == "ansi" then t("ansi_help"):get() else t("syntax_help"):get()
			end,
			color = function() return if problem:get() ~= "" or not valid() then "$nia.tone.danger.ink" else "$text.secondary" end,
			text_size = "$font.size.sm", wrap = true, live = "polite",
		},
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
