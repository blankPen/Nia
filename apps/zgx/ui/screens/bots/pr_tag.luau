-- A ticket's pull request, as a chip that opens the link: its number and
-- state in the state's colour and glyph (open, merged, closed, draft), the
-- same words the design system's pull request badge uses. The state comes
-- from the ticket's `pullRequestState` (src/bots.rs reads it from the
-- engine and puts it on both the list rows and a ticket's details). A
-- ticket whose state hasn't been read yet keeps the neutral accent chip,
-- never claiming a state it doesn't know.
--
--   PrTag.of(ticket)                   url, "PR #186", "186"
--   PrTag.chip(ticket, url, label, number, opts)   the link chip
--
-- Placeholder links such as `https://github.com/example/repo/pull/7` (or
-- example hosts) are not a real pull request and never render as a chip.

local ds = require("@ds")
local Links = require("@ds/links")
local locale = require("@ds/locale")

local M = {}

export type PrState = "open" | "merged" | "closed" | "draft"

local STATES: { [string]: { icon: any, ink: string, wash: string } } = {
	open = { icon = "pull-request", ink = "$nia.pr.open", wash = "$nia.tone.success.wash" },
	merged = { icon = "git-merge", ink = "$nia.pr.merged", wash = "$nia.tone.accent.wash" },
	closed = { icon = "pull-request-closed", ink = "$nia.pr.closed", wash = "$nia.tone.danger.wash" },
	draft = { icon = "pull-request-draft", ink = "$nia.pr.draft", wash = "$nia.tone.neutral.wash" },
}

-- What a chip looks like before its state is known: the accent it always
-- had, with the plain pull request glyph.
local UNKNOWN = { icon = "pull-request", ink = "$nia.tone.accent.ink", wash = "$nia.tone.accent.wash" }

-- Placeholder links such as `https://github.com/example/repo/pull/7` (or
-- example hosts) are not a real pull request and never render as a PR chip.
local function placeholder_host(host: string): boolean
	if host == "localhost" or host == "127.0.0.1" or host == "0.0.0.0" then
		return true
	end
	for _, suffix in ipairs({ ".invalid", ".test", ".example", ".localhost" }) do
		if #host > #suffix and string.sub(host, #host - #suffix + 1) == suffix then
			return true
		end
	end
	for _, bad in ipairs({ "example.com", "example.org", "example.net", "example.invalid" }) do
		if host == bad then
			return true
		end
	end
	return false
end

local function placeholder_repo(owner: string, repo: string): boolean
	for _, bad in ipairs({
		"example",
		"example-org",
		"owner",
		"placeholder",
		"your-name",
		"your-org",
		"your-username",
		"yourname",
		"username",
	}) do
		if owner == bad then
			return true
		end
	end
	for _, bad in ipairs({ "example", "your-repo", "your_repo", "placeholder", "repository" }) do
		if repo == bad then
			return true
		end
	end
	return false
end

-- A ticket's pull request link, its short name ("PR #186") and its number
-- ("186"); nil when the ticket names no real pull request.
function M.of(ticket: any): (string?, string?, string?)
	local url = ticket and ticket.pullRequest
	if type(url) ~= "string" then
		return nil, nil, nil
	end
	url = string.match(url, "^%s*(.-)%s*$") or ""
	local rest = string.match(url, "^[Hh][Tt][Tt][Pp][Ss]?://(.+)$")
	if not rest then
		return nil, nil, nil
	end
	local authority, path = string.match(rest, "^([^/?#]*)(.*)$")
	if not authority or authority == "" or string.find(authority, "@", 1, true) then
		return nil, nil, nil
	end
	local host = string.lower((string.gsub(authority, ":%d+$", "")))
	host = (string.gsub(host, "%.$", ""))
	if not string.find(host, ".", 1, true) or placeholder_host(host) then
		return nil, nil, nil
	end
	local parts: { string } = {}
	for part in string.gmatch(string.match(path or "", "^[^?#]*") or "", "[^/]+") do
		table.insert(parts, part)
	end
	local marker: number? = nil
	local number: string? = nil
	for index = 1, #parts - 1 do
		local next_part = parts[index + 1]
		if
			(
				parts[index] == "pull"
				or parts[index] == "merge_requests"
				or parts[index] == "pull-requests"
			)
			and string.match(next_part, "^%d+$")
			and tonumber(next_part)
			and tonumber(next_part) > 0
		then
			marker = index
			number = next_part
			break
		end
	end
	if not marker or not number then
		return nil, nil, nil
	end
	local repo_index = if parts[marker - 1] == "-" then marker - 2 else marker - 1
	local owner_index = repo_index - 1
	if owner_index < 1 then
		return nil, nil, nil
	end
	if placeholder_repo(string.lower(parts[owner_index]), string.lower(parts[repo_index])) then
		return nil, nil, nil
	end
	return url, `PR #{number}`, number
end

-- The ticket's pull request state, when it is one the design system knows.
function M.state_of(ticket: any): PrState?
	local state = ticket and ticket.pullRequestState
	if type(state) == "string" and STATES[state] then
		return state :: any
	end
	return nil
end

-- The pull request as a link that goes where a PR link in the chat goes
-- (the app's browser tab when Nia takes links, else the system's browser).
-- Clicking it never opens the worker row underneath. Its state shows in
-- the glyph and colour, and its label names the state for assistive tech.
function M.chip(
	ticket: any,
	url: string,
	label: string,
	number: string?,
	opts: { id_prefix: string?, class: string? }?
): Node
	local state = M.state_of(ticket)
	local look = if state then STATES[state] else UNKNOWN
	local id_prefix = if opts and opts.id_prefix then opts.id_prefix else "bots-issue-pr"
	local accessible = if state and number
		then locale.s("ds.badge.pr.label", { n = number, state = state })
		else label
	return ui.button {
		id = `{id_prefix}-{ticket.id}`,
		class = if opts and opts.class then opts.class else "bot-issue-pr",
		label = accessible,
		h = 22,
		shrink = 0,
		items = "center",
		gap = "$space.1",
		px = "$space.1",
		rounded = "$radius.sm",
		bg = look.wash,
		hover = { opacity = 0.85 },
		active = { bg = "$pressed" },
		cursor = "pointer",
		focus = { outline = 2, outline_color = "$accent" },
		tooltip = url,
		on_click = function()
			Links.open(url)
		end,
		ds.Icon { name = look.icon, size = 11, color = look.ink },
		ui.text {
			label,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			color = look.ink,
			tabular = true,
		},
	}
end

return M
