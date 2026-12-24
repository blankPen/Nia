-- Smart colour is an editor operation. The result is an ordinary palette:
-- applying it never requires this module, or a second source of theme state.
local colours = require("@ds/palettes")
local scale = require("@ds/palette")

local M = {}
local mix, ensure, solid = colours.mix, colours.ensure, colours.alpha
local white = colours.on(scale.gray["950"])

-- Each scene reads only its three anchors and any surfaces outside its scope.
-- Do not feed previously generated colours back into the next slider step.
M.anchors = {
	all = { "accent", "background", "text" },
	interface = { "accent", "background", "text" },
	code = { "keyword", "string", "function" },
	terminal = { "terminal", "blue", "green" },
}

-- Choose a step of the design system's OKLCH ramps for the actual surface,
-- including a terminal that has the opposite polarity to the window.
local function dark_surface(bg: string): boolean
	return colours.on(bg) == white
end

local function tone(hue: string, bg: string, accent: string, amount: number): string
	local ramp = scale[hue]
	local base = if dark_surface(bg) then ramp["300"] else ramp["700"]
	return mix(base, solid(accent, 1), amount)
end

-- The same wash that lifts dark panels shades the frame in light mode.
local function frame(pane: string, p: any): string
	local ink = ensure(solid(p.text, 1), { pane }, 4.5)
	return mix(mix(pane, solid(p.accent, 1), 0.035), ink, 0.035)
end

export type LightBase = { background: string, pane: string? }

-- Saved themes only contain the final colours. Recognise a frame derived
-- from the panel so reopening and generating again doesn't lift it twice.
function M.light_base(p: any): LightBase
	local bg = solid(p.background, 1)
	if p.pane and frame(p.pane, p) == bg and colours.contrast(p.pane, white) < colours.contrast(bg, white) then
		return { background = p.background, pane = p.pane }
	end
	return { background = p.background }
end

local function light_surfaces(p: any, input: LightBase): (string, string)
	local base = solid(input.background, 1)
	local pane = input.pane or mix(base, white, 0.65)
	local window = frame(pane, p)
	-- Keep the chosen window whenever the lift already gives enough separation.
	if not input.pane and colours.contrast(base, white) >= colours.contrast(window, white) then
		return input.background, pane
	end
	return window .. input.background:sub(8), pane
end

local function interface(p: any, base: LightBase?)
	local pane: string? = nil
	if p.kind == "light" or p.kind == "high-contrast-light" then
		p.background, pane = light_surfaces(p, base or M.light_base(p))
	end
	local bg, accent = solid(p.background, 1), solid(p.accent, 1)
	local ink = ensure(solid(p.text, 1), { bg }, 4.5)
	local onDark = dark_surface(bg)
	local lift = if onDark then ink else colours.on(ink)
	local canvas = mix(bg, accent, 0.035)
	p.shell = mix(bg, accent, 0.055)
	p.pane = pane or mix(canvas, ink, if onDark then 0.045 else 0.035)
	p.card = mix(canvas, lift, if onDark then 0.09 else 0.65)
	p.group = p.card
	p.raised = mix(canvas, ink, if onDark then 0.17 else 0.11)
	p.popup = mix(canvas, lift, if onDark then 0.13 else 0.85)
	p.field = mix(bg, accent, if onDark then 0.055 else 0.09)
	local surfaces = { bg, p.shell, p.pane, p.card, p.popup, p.field }
	p.muted = ensure(mix(bg, ink, 0.64), surfaces, 4.5)
	p.faint = ensure(mix(bg, ink, 0.46), surfaces, 3)
	-- Keep familiar status hues. A blue or monochrome accent must never
	-- turn a destructive action into a second primary action.
	p.success = ensure(tone("emerald", bg, accent, 0.12), surfaces, 4.5)
	p.warning = ensure(tone("amber", bg, accent, 0.1), surfaces, 4.5)
	p.danger = ensure(tone("red", bg, accent, 0.08), surfaces, 4.5)
	p.info = ensure(tone("sky", bg, accent, 0.18), surfaces, 4.5)
	p.series = {}
	for i, hue in colours.SERIES do
		p.series[i] = ensure(tone(hue, bg, accent, 0.1), surfaces, 3)
	end
end

local function code(p: any, keyword: string, str: string, fn: string)
	local bg = p.background
	local surfaces = { bg, p.card or bg, p.pane or bg, p.group or bg }
	local ink = ensure(p.text, surfaces, 4.5)
	local function readable(c: string): string
		return ensure(c, surfaces, 4.5)
	end
	p.syntax = {
		ensure(mix(bg, ink, 0.55), surfaces, 3), keyword, str,
		readable(tone("orange", bg, keyword, 0.16)),
		readable(mix(str, fn, 0.55)), fn,
		readable(mix(fn, ink, 0.35)), readable(mix(ink, keyword, 0.32)),
		ensure(mix(bg, ink, 0.66), surfaces, 3),
		readable(tone("rose", bg, keyword, 0.32)),
		readable(tone("amber", bg, str, 0.2)),
		readable(tone("red", bg, keyword, 0.06)),
	}
end

local function terminal(p: any, bg: string, blue: string, green: string)
	local ink = colours.on(bg)
	local onDark = dark_surface(bg)
	local strong, quiet = mix(bg, ink, 0.8), mix(bg, ink, 0.39)
	local row = {
		if onDark then quiet else strong, tone("red", bg, blue, 0.09), green,
		tone("yellow", bg, green, 0.1), blue, tone("purple", bg, blue, 0.26),
		tone("cyan", bg, mix(blue, green, 0.5), 0.32), if onDark then strong else quiet,
	}
	p.terminal = bg
	p.ansi = {}
	for i, color in row do
		local dim = if onDark then i == 1 else i == 8
		local normal = ensure(color, { bg }, if dim then 3 else 4.5)
		p.ansi[i] = if i == 3 or i == 5 then color else normal
		p.ansi[i + 8] = mix(normal, ink, 0.22)
	end
end

function M.generate(source: any, scene: string, base: LightBase?): any
	local p = table.clone(source)
	if scene == "all" or scene == "interface" then
		interface(p, base)
	end
	if scene == "all" then
		local bg, accent = p.background, solid(p.accent, 1)
		local surfaces = { bg, p.pane, p.card }
		local function hue(name: string, amount: number): string
			return ensure(tone(name, bg, accent, amount), surfaces, 4.5)
		end
		code(p, hue("violet", 0.4), p.success, ensure(accent, surfaces, 4.5))
		terminal(p, p.pane, hue("blue", 0.28), hue("green", 0.16))
	elseif scene == "code" then
		code(p, p.syntax[2], p.syntax[3], p.syntax[6])
	elseif scene == "terminal" then
		p.series = colours.series(source)
		terminal(p, p.terminal, p.ansi[5], p.ansi[3])
	end
	return p
end

return M
