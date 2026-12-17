-- A Bot's face: its picture (a built-in animated avatar from assets/bots,
-- or a custom one the engine wrote to a local file), or the default cute
-- character (white on a dark theme, black on a light one) when it has none.
--
--   face.PRESETS           the built-in animated ids (avatar = "preset:<id>")
--   face.src(avatar, file) the image source for a pair, or nil for default
--   face.view(props)       a Node at props.size points
--
-- `avatar` and `avatar_file` may be plain strings or functions of one, so a
-- face follows the tab's state as it loads or changes.

local ds = require("@ds")

local M = {}

-- The built-in animated avatars shipped with the app (ui/assets/bots).
M.PRESETS = { "orbit", "blink", "pulse", "spark", "wave", "bounce" }

local function clean(value: any): string
	if type(value) == "function" then
		value = value()
	end
	return if type(value) == "string" then value else ""
end

-- The image source for an avatar pair: a built-in animated asset, or the
-- engine's local file for a custom picture. "" means the default face.
function M.src(avatar: any, avatar_file: any): string
	local value = clean(avatar)
	if value == "" then
		return ""
	end
	local preset = string.match(value, "^preset:(.+)$")
	if preset then
		if table.find(M.PRESETS, preset) then
			return `assets/bots/{preset}.gif`
		end
		return ""
	end
	if string.sub(value, 1, 11) == "data:image/" then
		local file = clean(avatar_file)
		if file ~= "" then
			return file
		end
	end
	return ""
end

-- The default face, cut from assets/brand/logo_cute_{white,black}.png into
-- square pictures with a margin round the character: the white one on a dark
-- theme, the black one where the sunken well is light.
local DEFAULT_WHITE = "assets/bots/default_cute_white.png"
local DEFAULT_BLACK = "assets/bots/default_cute_black.png"

-- Which default picture: the black character on a light theme, the white
-- one on a dark theme (or when `light` is given outright).
function M.default_src(light: boolean?): string
	if light == nil then
		local kind = ui.theme.kind()
		light = kind == "light" or kind == "high-contrast-light"
	end
	return if light then DEFAULT_BLACK else DEFAULT_WHITE
end

local function default_face(size: number): Node
	return ds.Surface {
		kind = "sunken",
		w = size,
		h = size,
		shrink = 0,
		overflow = "hidden",
		ui.image {
			src = function(): string
				return M.default_src()
			end,
			w_full = true,
			h_full = true,
			fit = "cover",
			aria_hidden = true,
		},
	}
end

local function picture_face(src: string, size: number): Node
	return ds.Surface {
		kind = "sunken",
		w = size,
		h = size,
		shrink = 0,
		overflow = "hidden",
		ui.image {
			src = src,
			w_full = true,
			h_full = true,
			fit = "cover",
			aria_hidden = true,
		},
	}
end

function M.view(props: { avatar: any, avatar_file: any, size: number? }): Node
	local size = props.size or 36
	return ui.presence(function(): string
		return M.src(props.avatar, props.avatar_file)
	end, function(src: string): Node
		if src == "" then
			return default_face(size)
		end
		return picture_face(src, size)
	end, { w = size, h = size, shrink = 0 })
end

return M
