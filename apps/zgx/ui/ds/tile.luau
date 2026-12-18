-- A project's tile: its initials on its hue (the palette's 500, inked in its
-- 50). One tile wherever a project shows: the sidebar, a dropdown, the
-- composer's project.
--
-- A project's tile wears its name's first and last letters ("Nia" wears
-- "NA"), so two projects whose names begin alike don't look alike. Another
-- tile (a plugin's, an agent's) wears its name's first character alone.
--
-- `Tile { label = "Nia", hue = "violet", size = 18 }`; `inside` puts a
-- glyph where the initial goes (pinned's pin), and `hue` may be nil for a
-- neutral tile (a quiet wash, the glyph in secondary ink). `src` is the
-- project's own artwork (an image its people chose, else its favicon, as
-- Nia finds it in the checkout): shown whole in the tile's place, clipped
-- to its corner. `emoji` is a picture its people chose: the emoji in the
-- middle, an even inset all round, on a soft wash of its hue (none: the
-- neutral wash). Artwork wins over an emoji, an emoji over the initial.
-- `label`, `hue`, `src` and `emoji` may be functions (the tile of a choice
-- that changes): the tile follows them in place.
--
-- `project`: the project's id (or a function giving it), where the tile is a
-- project's: then it's `.project-icon`, a stable element plugins may replace
-- (`ui.change`), its box giving `project` (the id) to what replaces it. Its
-- look is the same either way.

export type Props = {
	label: (string | Message | () -> string?)?,
	hue: (string | () -> string?)?,
	size: number?,
	inside: Node?,
	src: (string | () -> string?)?,
	emoji: (string | () -> string?)?,
	project: (string | () -> string?)?,
}

-- Its corner grows a step with it: a sidebar's 18 takes the small radius,
-- a list row's 32 the next, a preview's 64 the large, so a big tile isn't a
-- square with chipped corners.
local control = require("@self/control")

local function corner(size: number): string
	return if size >= 56 then "$radius.xl" elseif size >= 32 then "$radius.md" else "$radius.sm"
end

-- An emoji's share of the tile: an even inset of about a fifth each side
-- on a big tile; a small one's emoji takes more of it (a glyph carries its
-- own side bearing, which at 7 points leaves a speck).
local EMOJI = 0.62
local EMOJI_SMALL = 0.8
-- How strongly an emoji tile's hue washes it: a tint under the emoji, not
-- the initial's solid fill (an emoji is in colour already).
local WASH = 0.22

local function read(v: (string | () -> string?)?): string?
	if type(v) == "function" then
		return v()
	end
	return v :: string?
end

-- A project's name's first and last letters, uppercased: "Nia" wears "NA",
-- so two projects whose names begin alike don't look alike. Two only when
-- both are letters: a Chinese name's first character alone fills its tile,
-- and a name of one letter wears that one.
local function letters(name: string): string
	local trimmed = string.match(name, "^%s*(.-)%s*$") or name
	local first = string.match(trimmed, "^" .. utf8.charpattern) or ""
	if first == "" then
		return ""
	end
	local last = first
	local at = 1
	while true do
		local nxt = utf8.offset(trimmed, 2, at)
		if not nxt then
			break
		end
		last = string.sub(trimmed, at, nxt - 1)
		at = nxt
	end
	if last == first or not string.match(first, "^%a$") or not string.match(last, "^%a$") then
		return string.upper(first)
	end
	return string.upper(first .. last)
end

-- Two capitals side by side, in em: how wide a project's two letters are,
-- and so how small their font has to be to keep them inside a small tile.
local PAIR = 1.4

local function tile(props: Props): Node
	local size = props.size or 18
	local radius = corner(size)
	local function artwork(): Node
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			ui.image {
				src = if type(props.src) == "function"
					then function(): string
						return (props.src :: () -> string?)() or ""
					end
					else props.src :: string,
				w_full = true,
				h_full = true,
				fit = "contain",
			},
		}
	end
	local function emoji(): Node
		local hue = props.hue
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			overflow = "hidden",
			relative = true,
			items = "center",
			justify = "center",
			bg = "$nia.secondary.bg",
			-- (The hue's own wash over the neutral one, so either theme's
			-- page shows through the same.)
			ui.div {
				absolute = true,
				left = 0,
				top = 0,
				w = size,
				h = size,
				bg = if type(hue) == "function"
					then function(): string
						local h = hue()
						return if h then `$palette.{h}.500` else "#00000000"
					end
					elseif hue then `$palette.{hue}.500`
					else "#00000000",
				opacity = WASH,
			},
			ui.text {
				if type(props.emoji) == "function"
					then function(): string
						return (props.emoji :: () -> string?)() or ""
					end
					else props.emoji :: string,
				text_size = ui.raw(math.floor(size * (if size < 32 then EMOJI_SMALL else EMOJI) + 0.5), "an emoji's glyph, in proportion to its tile"),
				line_height = size,
				h = size,
				align = "center",
				aria_hidden = true,
			},
		}
	end
	local function hued(): Node
		local hue = props.hue
		-- (A tile that is a project's wears two letters; another's one.)
		local project = props.project ~= nil
		local function initial(): string
			local name = control.text(props.label) or ""
			-- (A project's tile wears its name's first and last letters;
			-- another's (a plugin's, an agent's) its first character, whole:
			-- a name may start past ASCII.)
			if not project then
				local first = string.match(name, "^" .. utf8.charpattern) or ""
				return string.upper(first)
			end
			return letters(name)
		end
		return ui.div {
			w = size,
			h = size,
			shrink = 0,
			rounded = radius,
			bg = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.500` else "$nia.secondary.bg"
				end
				elseif hue then `$palette.{hue}.500`
				else "$nia.secondary.bg",
			color = if type(hue) == "function"
				then function(): string
					local h = hue()
					return if h then `$palette.{h}.50` else "$text.secondary"
				end
				elseif hue then `$palette.{hue}.50`
				else "$text.secondary",
			items = "center",
			justify = "center",
			props.inside or ui.text {
				if type(props.label) == "function" or control.is_message(props.label) then initial else initial(),
				-- (A big tile's initial grows with it: half its side. A
				-- project's two letters are wider, so a small tile's font
				-- gives them a margin of about an eighth of its side each
				-- way, keeping them off its edges.)
				text_size = if size >= 32
					then ui.raw(math.floor(size * 0.46 + 0.5), "a big tile's initial, in proportion to it")
					elseif project
					then ui.raw(math.floor(size * 0.75 / PAIR + 0.5), "a project's two letters, fitted to its tile with a margin each side")
					else "$font.size.xs",
				weight = "$font.weight.semibold",
			},
		}
	end
	local src, glyph = props.src, props.emoji
	if type(src) == "function" or type(glyph) == "function" then
		-- (Which one shows is a real swap: each kind built once, kept while
		-- it shows, its values followed in place.)
		return ui.switch(function(): string
			local s, e = read(src), read(glyph)
			return if s and s ~= "" then "artwork" elseif e and e ~= "" then "emoji" else "hued"
		end, {
			artwork = if src then artwork() else ui.div {},
			emoji = if glyph then emoji() else ui.div {},
			hued = hued(),
		})
	end
	if src and src ~= "" then
		return artwork()
	end
	if glyph and glyph ~= "" then
		return emoji()
	end
	return hued()
end

return function(props: Props): Node
	local project = props.project
	if project == nil then
		return tile(props)
	end
	-- A project's: `.project-icon`, in a box of its size giving its project
	-- (on the box, not on it: a plugin's replacement reads what's given
	-- above what it replaces). Both boxes are the tile's size: nothing moves.
	local size = props.size or 18
	return ui.div {
		w = size,
		h = size,
		shrink = 0,
		-- (A tile whose project changes: given as a state, followed.)
		provide = {
			project = if type(project) == "function"
				then ui.computed(function(): string?
					return (project :: () -> string?)()
				end)
				else project,
		},
		ui.div {
			class = "project-icon",
			w = size,
			h = size,
			shrink = 0,
			tile(props),
		},
	}
end
