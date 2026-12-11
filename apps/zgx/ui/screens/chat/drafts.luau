-- The drafts: a new chat's words, left behind when the person goes
-- elsewhere before sending them. They are the person's own, kept on
-- this device (and across launches), not the engine's: a draft is no
-- chat yet, and making it one would put it in the ledger, in the sync
-- and in the counts — and in every device's list of what was said.
--
-- The new chat's page is always empty: what was typed there and left
-- behind is a draft of its own, in the sidebar, to come back to. (The
-- page's own settings — the model, the project — stay as they are: they
-- are what a new chat starts with, not what a draft carries.)
--
--   drafts.all()          the drafts, the newest first
--   drafts.by_id(id)      one of them
--   drafts.add(draft)     a new one (the newest first; the oldest let go)
--   drafts.update(id, d)  its words again, as they've changed where it was opened
--   drafts.remove(id)     one thrown away
--   drafts.title_of(text) what a draft's row says of its words

local locale = require("@ds/locale")
local text_cut = require("@ds/text_cut")

local M = {}

export type Draft = {
	-- Its own id (a chat's is never one of these).
	id: string,
	-- What the sidebar's row says: the first line of its words, or
	-- "Draft" when it has none.
	title: string,
	-- Its words, its chips, the passages quoted into it, and what it
	-- carries (the files it names).
	text: string,
	atoms: { any },
	cargo: { any },
	quotes: { [string]: string },
	-- Where it was to be sent: the project it works in, the device it
	-- runs on.
	project: string?,
	device: string?,
	-- When it was made, and when it was last touched.
	created: number,
	updated: number,
}

-- How many are kept: the newest few. (The oldest are let go: a person
-- leaves a few behind, not hundreds.)
local MAX = 10

-- The drafts, the newest first.
local drafts = ui.persist("chat_drafts", {} :: { Draft })
-- Their ids' number (a draft's id says which it is).
local seq = ui.persist("chat_drafts_seq", 0)

-- The drafts, the newest first.
function M.all(): { Draft }
	return drafts:get()
end

-- One of them, by its id.
function M.by_id(id: string): Draft?
	for _, d in drafts:peek() do
		if d.id == id then
			return d
		end
	end
	return nil
end

-- What a draft's row says of its words: the first line of them, cut to a
-- row's worth. ("Draft" when it has no words: only files, perhaps.)
function M.title_of(text: string): string
	local line = string.match(text, "^[^\n]*") or ""
	line = string.match(line, "^%s*(.-)%s*$") or ""
	if line == "" then
		return locale.s("ds.sidebar.draft")
	end
	return text_cut.head(line, 60)
end

-- A new draft, the newest first; the oldest let go when there are too many.
function M.add(draft: {
	text: string,
	atoms: { any }?,
	cargo: { any }?,
	quotes: { [string]: string }?,
	project: string?,
	device: string?,
}): Draft
	local n = seq:peek() + 1
	seq:set(n)
	local now = os.time()
	local made: Draft = {
		id = `draft-{n}`,
		title = M.title_of(draft.text),
		text = draft.text,
		atoms = draft.atoms or {},
		cargo = draft.cargo or {},
		quotes = draft.quotes or {},
		project = draft.project,
		device = draft.device,
		created = now,
		updated = now,
	}
	local list = table.clone(drafts:peek())
	table.insert(list, 1, made)
	while #list > MAX do
		table.remove(list)
	end
	drafts:set(list)
	return made
end

-- Its words again, as they changed where it was opened (the new chat's
-- page, its card kept in the sidebar): the same draft, saying what they say
-- now, in the place it had in the list. `project` and `device` only when
-- given — a page that doesn't say where it goes leaves them as they were.
function M.update(id: string, draft: {
	text: string,
	atoms: { any }?,
	cargo: { any }?,
	quotes: { [string]: string }?,
	project: string?,
	device: string?,
}): Draft?
	local list = drafts:peek()
	for i, d in list do
		if d.id == id then
			local made: Draft = {
				id = id,
				title = M.title_of(draft.text),
				text = draft.text,
				atoms = draft.atoms or {},
				cargo = draft.cargo or {},
				quotes = draft.quotes or {},
				project = if draft.project ~= nil then draft.project else d.project,
				device = if draft.device ~= nil then draft.device else d.device,
				created = d.created,
				updated = os.time(),
			}
			local out = table.clone(list)
			out[i] = made
			drafts:set(out)
			return made
		end
	end
	return nil
end

-- One thrown away (the person did it, or it was sent).
function M.remove(id: string)
	local list = drafts:peek()
	local out: { Draft } = {}
	local gone = false
	for _, d in list do
		if d.id == id then
			gone = true
		else
			table.insert(out, d)
		end
	end
	if gone then
		drafts:set(out)
	end
end

return M
