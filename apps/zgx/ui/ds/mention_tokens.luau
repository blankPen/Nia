-- Mention tokens, in words alone (no part of the window, so the tests can
-- hold them to account): the token the caret is in, what a pick puts in
-- its place, how a list is filtered, a file's shortest own name, and the
-- draft's highlight. ds/composer_mentions wires these to the composer.

-- (By the `@ds` alias, not `@self`: the test runner resolves the one and
-- not the other.)
local markdown = require("@ds/markdown_edit")
local Icon = require("@ds/icon")

local M = {}

export type Trigger = "@" | "/" | "$"
export type Item = {
	-- What goes into the draft after the trigger (a path, a name).
	value: string,
	label: string,
	-- A line after the name: a file's folder, what a command does.
	detail: string?,
	-- A file's (its icon by its name), a folder's, or an icon of its own.
	file: boolean?,
	dir: boolean?,
	icon: Icon.Name?,
}
-- The items each trigger lists; nil while they load.
export type Sources = { [string]: { Item }? }
-- The token at the caret: its trigger, what has been typed after it, and
-- where it runs, in bytes from 0 (an input's selection's).
export type Token = { trigger: Trigger, query: string, from: number, to: number }

-- What a token is made of after its trigger: ASCII letters and digits, the
-- path punctuation, and any non-ASCII character that is not whitespace or
-- punctuation (a Chinese title, say). Lua's `%w` is ASCII only.
local WORD = "[%w%./_:%-]"
-- A command's run: ASCII alone (`/` names are English).
local COMMAND = "[%w%._:%-]"

-- Decodes the UTF-8 character at byte `i`: its code point and byte length,
-- or nil where the bytes do not spell one.
local function decode(s: string, i: number): (number?, number?)
	local b = string.byte(s, i)
	if not b then
		return nil, nil
	end
	if b < 0x80 then
		return b, 1
	end
	local n, cp
	if b >= 0xC2 and b <= 0xDF then
		n, cp = 2, b - 0xC0
	elseif b >= 0xE0 and b <= 0xEF then
		n, cp = 3, b - 0xE0
	elseif b >= 0xF0 and b <= 0xF4 then
		n, cp = 4, b - 0xF0
	else
		return nil, nil
	end
	if i + n - 1 > #s then
		return nil, nil
	end
	for k = 1, n - 1 do
		local c = string.byte(s, i + k)
		if not c or c < 0x80 or c > 0xBF then
			return nil, nil
		end
		cp = cp * 64 + (c - 0x80)
	end
	return cp, n
end

-- Whether a code point is a word's character: ASCII as `WORD` has it, and
-- beyond that anything but whitespace and punctuation (spaces, CJK
-- punctuation, fullwidth punctuation and the like are breaks).
local function is_word(cp: number): boolean
	if cp < 0x80 then
		return string.match(string.char(cp), WORD) ~= nil
	end
	if cp < 0xA0 or cp == 0x1680 or cp == 0xFEFF or (cp >= 0xFE00 and cp <= 0xFE0F) then
		return false
	end
	-- General punctuation (including the Unicode spaces), CJK punctuation,
	-- fullwidth punctuation.
	if (cp >= 0x2000 and cp <= 0x206F)
		or (cp >= 0x2E00 and cp <= 0x2E7F)
		or (cp >= 0x3000 and cp <= 0x303F)
		or (cp >= 0xFE30 and cp <= 0xFE4F)
		or (cp >= 0xFF01 and cp <= 0xFF0F)
		or (cp >= 0xFF1A and cp <= 0xFF20)
		or (cp >= 0xFF3B and cp <= 0xFF40)
		or (cp >= 0xFF5B and cp <= 0xFF65) then
		return false
	end
	return true
end

-- How many bytes the word character at byte `i` takes, or nil.
local function word_at(s: string, i: number): number?
	local cp, n = decode(s, i)
	if not cp or not is_word(cp) then
		return nil
	end
	return n
end

-- The UTF-8 character whose last byte is at `i`: its code point and byte
-- length, or nil.
local function ending(s: string, i: number): (number?, number?)
	local b = string.byte(s, i)
	if not b then
		return nil, nil
	end
	if b < 0x80 then
		return b, 1
	end
	local start = i
	while start > 1 do
		local c = string.byte(s, start)
		if c < 0x80 or c >= 0xC0 then
			break
		end
		start -= 1
	end
	local cp, n = decode(s, start)
	if not cp or start + n - 1 ~= i then
		return nil, nil
	end
	return cp, n
end

-- How many bytes the word character ending at byte `i` takes, or nil.
local function word_ending(s: string, i: number): number?
	local cp, n = ending(s, i)
	if not cp or not is_word(cp) then
		return nil
	end
	return n
end

-- Whether a trigger at byte `at` starts a token: at the start of the text,
-- after a space or an opening bracket, or (for Chinese text, written
-- without spaces) after non-ASCII punctuation.
local function starts_at(s: string, at: number): boolean
	if at <= 1 then
		return true
	end
	local prev = string.sub(s, at - 1, at - 1)
	if string.byte(prev) < 0x80 then
		return string.match(prev, "[%s%(%[{>]") ~= nil
	end
	local cp = ending(s, at - 1)
	return cp ~= nil and not is_word(cp)
end

-- How far from the caret a token is looked for, each way. A token never
-- crosses a line and none runs this long, so only the caret's line, this
-- much of it at most, is read: a keystroke in a draft of 30,000 lines costs
-- what one in a draft of a line does. (The whole draft was copied and
-- matched against at every keystroke: 9 ms of each, at 30,000 lines.)
local REACH = 1024

-- Whether the `upto` bytes of `text` leave it in a fenced block: an odd
-- number of its lines start with ``` (after blanks). Found with a plain
-- search, which skips the lines between fences rather than matching each.
local function fenced(text: string, upto: number): boolean
	local fences, from = 0, 1
	while true do
		local s = string.find(text, "```", from, true)
		if s == nil or s + 2 > upto then
			break
		end
		-- Only blanks (`%s`) between its line's start and it.
		local i = s - 1
		while i >= 1 do
			local c = string.byte(text, i)
			if c == 10 or (c ~= 32 and (c < 9 or c > 13)) then
				break
			end
			i -= 1
		end
		if i < 1 or string.byte(text, i) == 10 then
			fences += 1
		end
		-- (A line counts once, however many it holds.)
		local nl = string.find(text, "\n", s + 3, true)
		if nl == nil then
			break
		end
		from = nl + 1
	end
	return fences % 2 == 1
end

-- The token the caret is in, if any: its trigger, what has been typed
-- before the caret (the query), and where the whole token runs, to its
-- end past the caret too, so a pick replaces all of it (a caret in the
-- middle of `@queue.rs` picking another file leaves no tail behind). A
-- trigger starts a token only at a start, after a space, or after an
-- opening bracket.
function M.token(text: string, caret: number): Token?
	-- The caret's line before it (`REACH` of it at most), which starts
	-- `base` bytes into the text.
	local lo = math.max(1, caret - REACH + 1)
	local near = string.sub(text, lo, caret)
	local line = string.match(near, "^.*\n()")
	local base = lo - 1 + (if line then line - 1 else 0)
	local before = if line then string.sub(near, line) else near
	-- Where a token of `chars` (a Lua pattern) ends after the caret (a
	-- command's never crosses a slash).
	local function ends(chars: string): number
		local rest = string.match(string.sub(text, caret + 1, caret + REACH), "^" .. chars .. "*") or ""
		return caret + #rest
	end
	-- Where a `@` or `$` token ends after the caret: over word characters,
	-- Chinese among them.
	local function ends_word(): number
		local limit = math.min(#text, caret + REACH)
		local i = caret + 1
		while i <= limit do
			local n = word_at(text, i)
			if not n then
				break
			end
			i += n
		end
		return i - 1
	end
	-- `@` and `$`: back over the token's characters (a path's slashes among
	-- them) to the trigger.
	local at = #before
	while at > 0 do
		local n = word_ending(before, at)
		if not n then
			break
		end
		at -= n
	end
	local trigger = string.sub(before, at, at)
	if (trigger == "@" or trigger == "$") and starts_at(before, at) then
		local query = string.sub(before, at + 1)
		local to = ends_word()
		-- "$12" is money, wherever the caret sits in it.
		if trigger == "$" and string.match(string.sub(text, base + at + 1, to), "^%d") then
			return nil
		end
		-- Inside a fenced block, nothing.
		if fenced(text, base + at) then
			return nil
		end
		return { trigger = trigger :: Trigger, query = query, from = base + at - 1, to = to }
	end
	-- `/`: the run after the last slash, where that slash starts a word (a
	-- path's slashes never do), with no slash in the run.
	local s = string.find(before, "/" .. COMMAND .. "*$")
	if s and starts_at(before, s) and not fenced(text, base + s) then
		return { trigger = "/", query = string.sub(before, s + 1), from = base + s - 1, to = ends(COMMAND) }
	end
	return nil
end

-- What a pick puts in the draft: the token's whole run replaced by the
-- item's token and one space (none added where a space already follows).
-- Pure, for the tests: `(from, to, text)`, bytes from 0 as a field's
-- selection counts them, and the token written (a file by its name).
function M.pick(text: string, caret: number, item: Item, sources: Sources): (number?, number?, string?, string?)
	local t = M.token(text, caret)
	if not t then
		return nil, nil, nil, nil
	end
	-- (An action, as Nia's own `/model`: taken, its token goes.)
	if (item :: any).consume then
		return t.from, t.to, "", ""
	end
	local word = if item.file then M.short(sources[t.trigger] or {}, item) else item.value
	local token = `{t.trigger}{word}`
	local after = string.sub(text, t.to + 1, t.to + 1)
	local replacement = if after == " " then token else `{token} `
	return t.from, t.to, replacement, token
end

-- The items that match what was typed: those whose name or value holds it,
-- the ones starting with it first.
function M.filter(items: { Item }, query: string): { Item }
	local q = string.lower(query)
	if q == "" then
		return items
	end
	local starts: { Item } = {}
	local holds: { Item } = {}
	for _, it in items do
		local label = string.lower(it.label)
		local value = string.lower(it.value)
		if string.sub(label, 1, #q) == q or string.sub(value, 1, #q) == q then
			table.insert(starts, it)
		elseif string.find(label, q, 1, true) or string.find(value, q, 1, true) then
			table.insert(holds, it)
		end
	end
	for _, it in holds do
		table.insert(starts, it)
	end
	return starts
end

-- The shortest end of a file's path that tells it from the others of its
-- name: its name alone, else a folder more until no other ends the same.
function M.short(items: { Item }, item: Item): string
	local function tail(path: string, parts: number): string
		local segments: { string } = {}
		for seg in string.gmatch(path, "[^/]+") do
			table.insert(segments, seg)
		end
		local from = math.max(1, #segments - parts + 1)
		return table.concat(segments, "/", from)
	end
	local parts = 1
	while parts < 8 do
		local mine = tail(item.value, parts)
		local clash = false
		for _, other in items do
			if other.value ~= item.value and tail(other.value, parts) == mine then
				clash = true
				break
			end
		end
		if not clash then
			return mine
		end
		parts += 1
	end
	return item.value
end

-- The draft's highlight: markdown as it is typed, and each token
-- mentioned in its type. A span's state is the markdown's (a fenced block).
function M.highlight(line: string, state: number): ({ { any } }, number)
	local spans, next = markdown.highlight(line, state)
	if state ~= 0 then
		return spans, next
	end
	local at = 1
	while true do
		local s = string.find(line, "[@/$]", at)
		if not s then
			break
		end
		local trigger = string.sub(line, s, s)
		local e = s
		if trigger == "/" then
			-- Commands are ASCII: a run stops at anything else.
			local rest = string.match(string.sub(line, s + 1), "^" .. WORD .. "*") or ""
			e = s + #rest
		else
			local i = s + 1
			while i <= #line do
				local n = word_at(line, i)
				if not n then
					break
				end
				i += n
			end
			e = i - 1
		end
		if e <= s then
			at = s + 1
		else
			local from = s
			local token = string.sub(line, s, e)
			local ok = starts_at(line, from)
			if ok and trigger == "$" and string.match(token, "^%$%d") then
				ok = false
			end
			if ok and trigger == "/" and string.find(token, "/", 2, true) then
				ok = false
			end
			if ok then
				-- A token ending in punctuation gives it back to the sentence.
				local last = e
				while last > from and string.match(string.sub(line, last, last), "[%.:,]") do
					last -= 1
				end
				if last > from then
					local ink = if trigger == "@" then "$nia.composer.token.file" else "$nia.composer.token.action"
					table.insert(spans, { from, from, "$nia.composer.token.trigger" } :: any)
					table.insert(spans, { from + 1, last, ink, weight = 500 } :: any)
				end
			end
			at = e + 1
		end
	end
	return spans, next
end

return M
