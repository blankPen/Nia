-- Only run inside theme_usage.py's temporary zgx host. Exercise the same
-- registration path as the editor, without a real catalogue or preferences.
local config = require("@app/usage_config")
require("@ds/tokens").setup()
local palettes = require("@ds/palettes")
local material = require("@ds/material")
local look = require("@ds/look")
local data = require("@app/themes_fixture_data")
palettes.library():set({ state = "ready", list = data.BUILTIN, entries = data.ENTRIES, chosen = {} })
ui.theme.follow_system(false)
local results = ui.state("results", {} :: { [string]: string })
local args = ui.state("args", {} :: any)

ui.command { id = "apply", title = "Apply", run = function()
	local a = args:peek()
	material.frosted:set(a.glass)
	ui.theme.current:set(palettes.scheme[a.kind])
	if a.key == "original" then
		palettes.preview():set(nil)
		return
	end
	local p: any = table.clone(palettes.find("nia-" .. a.kind) :: any)
	p.id, p.inheritNia = "draft", true
	local name, index = string.match(a.key, "^(%a+)%.(%d+)$")
	if name then
		-- Match the editor: changing a terminal colour snapshots the old
		-- chart hues, and changing a chart hue retains the old info colour.
		if name == "ansi" or name == "series" then p.series = palettes.series(p) end
		if name == "series" then p.info = p.series[6] end
		p[name] = table.clone(p[name])
		p[name][tonumber(index)] = a.color
	elseif a.key ~= "unmodified" then
		p[a.key] = a.color
		if a.key == "accent" or a.key == "danger" then p.autoInk = true end
	end
	palettes.preview():set({ palette = p, useAccent = false })
end }

-- ui.theme.get outside a node reads the named theme. Register the same
-- token overrides as the shell, preserving references so dependent tokens
-- (such as a field placeholder) also follow the solid text override.
ui.command { id = "scope", title = "Scope", run = function()
	local kind = args:peek().kind
	local scope = look.window_theme() or {}
	for key, value in scope do
		if type(value) == "string" and value:sub(1, 1) == "$" then
			scope[key] = "{" .. value:sub(2) .. "}"
		end
	end
	local name = "usage-" .. kind
	ui.theme.register { name = name, type = kind, extends = palettes.scheme[kind], tokens = scope }
	ui.theme.current:set(name)
end }

ui.command { id = "read", title = "Read", run = function()
	local out = {}
	for _, name in config.names do
		local value = ui.theme.get(name)
		if type(value) == "string" and value:match("^#%x+$") then
			out[name] = value
		elseif type(value) == "table" and value[1] and value[1].color then
			local colors = {}
			for _, shadow in value do
				table.insert(colors, shadow.color)
			end
			out[name] = table.concat(colors, "/")
		end
	end
	results:set(out)
end }
return ui.text { "Nia" }
